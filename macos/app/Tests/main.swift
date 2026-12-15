// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Unit tests for the Foundation-only parts of the app: status JSON decoding
// (SPEC section 7.8; 0.0.2 and 0.0.1 documents), poll result
// interpretation, menu text presentation, the control menus (device
// channels, receive buffer, presets, lock) and API requests (SPEC 10,
// 13.9).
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

test("status polling is fast only while the menu or routing window is open") {
    let client = StatusClient()
    checkEqual(client.backgroundInterval, 10.0)
    checkEqual(client.isActive, false)
    checkEqual(client.currentInterval, 10.0)
    // Not started: only the state changes, no request is made.
    client.setActive(true)
    checkEqual(client.isActive, true)
    checkEqual(client.currentInterval, 2.0)
    client.setActive(false)
    checkEqual(client.currentInterval, 10.0)
    checkEqual(client.current, .connecting)
    checkEqual(StatusClient.pollInterval(active: true, interval: 2, backgroundInterval: 10), 2.0)
    checkEqual(StatusClient.pollInterval(active: false, interval: 2, backgroundInterval: 10), 10.0)
    // A background interval shorter than the active one never speeds up.
    checkEqual(StatusClient.pollInterval(active: false, interval: 2, backgroundInterval: 1), 2.0)
}

// MARK: - Presentation

test("present online, locked follower") {
    let s = try decode(fullStatusJSON)
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.symbolName, "infinity")
    checkEqual(p.lines, [
        "Engine: running · v0.0.1 · up 1h 02m",
        "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset -1.2 µs",
        "Driver: running",
        "Network: en0 · 192.168.1.20",
        "Sending: 1 stream",
        "Receiving: 1 of 2 streams (1 silent)",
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
    checkEqual(p.lines[4], "Sending: 1 stream")
    checkEqual(p.lines[5], "Receiving: 0 of 0 streams")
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
    checkEqual(p.symbolName, "infinity")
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
    checkEqual(p.symbolName, "infinity")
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

test("present follower locked without a delay measurement") {
    var s = try decode(fullStatusJSON)
    s.clock.lockState = "locked_without_delay"
    let p = StatusPresenter.present(.online(s, at: Date()))
    check(p.lines[1].hasPrefix("Clock: PTP locked, no delay measurement · GM "), "\(p.lines)")
    s.clock.lockState = "locked"
    let q = StatusPresenter.present(.online(s, at: Date()))
    check(q.lines[1].hasPrefix("Clock: PTP locked · GM "), "\(q.lines)")
}

test("clock lock_state decodes, empty from older engines") {
    let json = #"{"mode":"auto","role":"follower","locked":true,"lock_state":"locked_without_delay"}"#
    let c = try JSONDecoder().decode(ClockStatus.self, from: Data(json.utf8))
    checkEqual(c.lockState, "locked_without_delay")
    let old = try JSONDecoder().decode(ClockStatus.self, from: Data(#"{"role":"follower","locked":true}"#.utf8))
    checkEqual(old.lockState, "")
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
    checkEqual(p.lines.count, 5)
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
    checkEqual(p.lines[5], "Sending: 1 stream")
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
        "Sending: 0 of 1 stream",
        "Receiving: 1 of 2 streams (1 silent)",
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
    let errorLines = Array(p.lines.dropFirst(6))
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
    checkEqual(p1.lines, ["Engine not running (check Login Items > Allow in the Background)"])
    checkEqual(p1.tooltip, "EtherAudio: engine not running")

    let p2 = StatusPresenter.present(.offline(reason: "x", since: since), now: since.addingTimeInterval(75))
    checkEqual(p2.lines, ["Engine: not reachable", "x", "Unreachable for 1m 15s"])
    checkEqual(p2.tooltip, "EtherAudio: engine not reachable")
}

test("engine not running points at Allow in the Background (Mac mini test)") {
    // What the poller reports when nothing listens on port 47800 (launchd
    // does not run etheraudiod, e.g. it is switched off under System
    // Settings > General > Login Items > Allow in the Background).
    let since = Date(timeIntervalSince1970: 5_000)
    guard case .failure(let refused) = StatusClient.interpret(
        data: nil, response: nil, error: URLError(.cannotConnectToHost)) else {
        check(false, "connection refused must fail")
        return
    }
    checkEqual(refused.message, StatusClient.notRunningMessage)
    let p = StatusPresenter.present(.offline(reason: refused.message, since: since),
                                    now: since.addingTimeInterval(30))
    checkEqual(p.lines, [StatusPresenter.engineNotRunningLine, "Unreachable for 30s"])
    checkEqual(StatusPresenter.engineNotRunningLine,
               "Engine not running (check Login Items > Allow in the Background)")
    // A timeout means the engine runs but is stuck: no Login Items hint.
    guard case .failure(let slow) = StatusClient.interpret(
        data: nil, response: nil, error: URLError(.timedOut)) else {
        check(false, "timeout must fail")
        return
    }
    let t = StatusPresenter.present(.offline(reason: slow.message, since: since), now: since)
    checkEqual(t.lines, ["Engine: not reachable", "Engine did not answer in time"])
    check(!t.lines.contains(StatusPresenter.engineNotRunningLine), "no hint on timeout")
    // Menu alerts from the control menus say the same.
    let down = APIClient.interpret(data: nil, response: nil, error: URLError(.cannotConnectToHost))
    check(down.errorMessage?.contains("Login Items > Allow in the Background") == true,
          "alert hint: \(down.errorMessage ?? "nil")")
}

test("present connecting") {
    let p = StatusPresenter.present(.connecting)
    checkEqual(p.lines, ["Engine: connecting…"])
    checkEqual(p.symbolName, "infinity")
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
    checkEqual(StatusPresenter.formatNanoseconds(.infinity), "-")
}

// MARK: - Open at Login (APP-2)

test("login item: first launch of installed copy registers once") {
    let installed = "/Applications/EtherAudio.app"
    func action(_ applied: Bool, _ st: LoginItemStatus, _ path: String = installed,
                _ registered: String? = installed) -> LoginItemPolicy.LaunchAction {
        LoginItemPolicy.launchAction(defaultApplied: applied, status: st, bundlePath: path,
                                     registeredPath: registered)
    }
    checkEqual(action(false, .notRegistered, installed, nil), .register)
    checkEqual(action(false, .notFound, installed + "/", nil), .register)
    // Already registered by this copy (reinstall): only record the flag.
    checkEqual(action(false, .enabled), .markApplied)
    checkEqual(action(false, .requiresApproval), .markApplied)
    checkEqual(action(false, .requiresApproval, installed, nil), .markApplied)
    // Default applied before: a later opt-out is respected.
    for st in [LoginItemStatus.notRegistered, .notFound, .enabled, .requiresApproval] {
        checkEqual(action(true, st), .none, "\(st)")
    }
}

test("login item: copies outside /Applications never register") {
    let paths = ["", "/Users/me/etheraudio/macos/app/build.noindex/EtherAudio.app",
                 "/Users/me/etheraudio/dist/root/Applications/EtherAudio.app",
                 "/Users/me/etheraudio/dist/root.noindex/Applications/EtherAudio.app",
                 "/Applications/Utilities/EtherAudio.app", "/Applications/EtherAudio 2.app",
                 "/Volumes/X/Applications/EtherAudio.app", "/Applications/../tmp/EtherAudio.app"]
    for path in paths {
        for st in [LoginItemStatus.notRegistered, .notFound, .enabled, .requiresApproval] {
            for applied in [false, true] {
                for registered in [nil, path, "/Applications/EtherAudio.app"] {
                    checkEqual(LoginItemPolicy.launchAction(defaultApplied: applied, status: st,
                                                            bundlePath: path, registeredPath: registered),
                               .none, "launch \(path) \(st)")
                }
            }
            // The menu never registers or unregisters from such a copy.
            checkEqual(LoginItemPolicy.toggleAction(for: st, bundlePath: path), .none, "toggle \(path) \(st)")
            // The item is disabled, unchecked, and says why.
            let item = LoginItemPolicy.menuItem(status: st, bundlePath: path)
            check(!item.isEnabled, "disabled in \(path)")
            checkEqual(item.state, .off)
            checkEqual(item.title, "Open at Login (only from /Applications/EtherAudio.app)")
            check(item.toolTip.contains("/Applications/EtherAudio.app"), "tooltip names the installed copy")
            if !path.isEmpty {
                check(item.toolTip.contains(path), "tooltip names the running copy: \(item.toolTip)")
            }
        }
    }
    check(LoginItemPolicy.isInstalledCopy("/Applications/./EtherAudio.app"), "dot component")
    check(LoginItemPolicy.isInstalledCopy("/Applications/EtherAudio.app/"), "trailing slash")
    check(!LoginItemPolicy.isInstalledCopy("/Applications/../tmp/EtherAudio.app"), "dot-dot component")
}

test("login item: installed copy takes over a login item registered elsewhere") {
    // Mac mini test: a copy in ~/etheraudio/dist/root/Applications had
    // registered itself (0.0.1 allowed that from the menu), so macOS would
    // start that copy at login. 0.0.1 recorded no path at all.
    let installed = "/Applications/EtherAudio.app"
    for registered in [nil, "", "/Users/me/etheraudio/dist/root/Applications/EtherAudio.app",
                       "/Users/me/etheraudio/macos/app/build/EtherAudio.app"] as [String?] {
        for applied in [false, true] {
            checkEqual(LoginItemPolicy.launchAction(defaultApplied: applied, status: .enabled,
                                                    bundlePath: installed, registeredPath: registered),
                       .reregister, "registered by \(registered ?? "nil")")
        }
        // Off, or waiting for approval: nothing to move (and an opt-out
        // stays an opt-out).
        checkEqual(LoginItemPolicy.launchAction(defaultApplied: true, status: .notRegistered,
                                                bundlePath: installed, registeredPath: registered), .none)
        checkEqual(LoginItemPolicy.launchAction(defaultApplied: true, status: .requiresApproval,
                                                bundlePath: installed, registeredPath: registered), .none)
    }
    // Once moved, later launches leave it alone.
    checkEqual(LoginItemPolicy.launchAction(defaultApplied: true, status: .enabled,
                                            bundlePath: installed, registeredPath: installed + "/"), .none)
    checkEqual(LoginItemPolicy.registeredPathKey, "LoginItemRegisteredPath")
    checkEqual(LoginItemPolicy.defaultAppliedKey, "LoginItemDefaultApplied")
}

test("login item: failed registration is retried next launch") {
    check(!LoginItemPolicy.registrationApplied(statusAfter: .notRegistered), "notRegistered")
    check(!LoginItemPolicy.registrationApplied(statusAfter: .notFound), "notFound")
    check(LoginItemPolicy.registrationApplied(statusAfter: .enabled), "enabled")
    check(LoginItemPolicy.registrationApplied(statusAfter: .requiresApproval), "requiresApproval")
}

test("login item: menu toggle and state") {
    let installed = "/Applications/EtherAudio.app"
    checkEqual(LoginItemPolicy.toggleAction(for: .enabled, bundlePath: installed), .unregister)
    checkEqual(LoginItemPolicy.toggleAction(for: .notRegistered, bundlePath: installed), .register)
    checkEqual(LoginItemPolicy.toggleAction(for: .notFound, bundlePath: installed), .register)
    checkEqual(LoginItemPolicy.toggleAction(for: .requiresApproval, bundlePath: installed), .openSystemSettings)
    check(LoginItemPolicy.shouldOpenSystemSettings(afterRegister: .requiresApproval), "approval")
    check(!LoginItemPolicy.shouldOpenSystemSettings(afterRegister: .enabled), "enabled")
    checkEqual(LoginItemPolicy.menuState(for: .enabled), .on)
    checkEqual(LoginItemPolicy.menuState(for: .requiresApproval), .mixed)
    checkEqual(LoginItemPolicy.menuState(for: .notRegistered), .off)
    checkEqual(LoginItemPolicy.menuState(for: .notFound), .off)
    checkEqual(LoginItemPolicy.menuTitle, "Open at Login")
    check(LoginItemPolicy.menuToolTip(for: .requiresApproval).contains("Login Items"), "tooltip")
    checkEqual(LoginItemPolicy.menuItem(status: .enabled, bundlePath: installed),
               LoginItemPolicy.MenuItem(title: "Open at Login", isEnabled: true, state: .on,
                                        toolTip: "EtherAudio opens automatically when you log in."))
    let pending = LoginItemPolicy.menuItem(status: .requiresApproval, bundlePath: installed)
    check(pending.isEnabled, "enabled in /Applications")
    checkEqual(pending.state, .mixed)
    checkEqual(LoginItemPolicy.menuItem(status: .notFound, bundlePath: installed).state, .off)
}

// MARK: - Single instance (Mac mini test: a second copy ran from dist/root)

test("single instance: a later launch hands over to the running copy") {
    let t0 = Date(timeIntervalSince1970: 1_000)
    let running = AppInstance(pid: 400, launchDate: t0,
                              bundlePath: "/Users/me/etheraudio/dist/root/Applications/EtherAudio.app")
    let me = AppInstance(pid: 900, launchDate: t0.addingTimeInterval(3600),
                         bundlePath: "/Applications/EtherAudio.app")
    // NSRunningApplication lists this process too.
    checkEqual(SingleInstancePolicy.instanceToActivate(own: me, others: [running, me]), running)
    // The running copy keeps running when it looks at the same list.
    checkEqual(SingleInstancePolicy.instanceToActivate(own: running, others: [running, me]), nil)
    // Alone: keep running.
    checkEqual(SingleInstancePolicy.instanceToActivate(own: me, others: [me]), nil)
    checkEqual(SingleInstancePolicy.instanceToActivate(own: me, others: []), nil)
    // A copy that is already quitting does not count.
    var quitting = running
    quitting.isTerminated = true
    checkEqual(SingleInstancePolicy.instanceToActivate(own: me, others: [quitting, me]), nil)
}

test("single instance: two copies started together, exactly one survives") {
    let t = Date(timeIntervalSince1970: 2_000)
    let cases: [(AppInstance, AppInstance)] = [
        (AppInstance(pid: 10, launchDate: t, bundlePath: "a"), AppInstance(pid: 11, launchDate: t, bundlePath: "b")),
        (AppInstance(pid: 10, launchDate: nil, bundlePath: "a"), AppInstance(pid: 11, launchDate: nil, bundlePath: "b")),
        (AppInstance(pid: 10, launchDate: t, bundlePath: "a"), AppInstance(pid: 11, launchDate: nil, bundlePath: "b")),
        (AppInstance(pid: 50, launchDate: t, bundlePath: "a"),
         AppInstance(pid: 11, launchDate: t.addingTimeInterval(0.01), bundlePath: "b")),
    ]
    for (a, b) in cases {
        let aQuits = SingleInstancePolicy.instanceToActivate(own: a, others: [a, b]) != nil
        let bQuits = SingleInstancePolicy.instanceToActivate(own: b, others: [a, b]) != nil
        check(aQuits != bQuits, "exactly one quits: \(a.pid) \(b.pid)")
    }
    // The earlier launch date wins over a lower pid.
    let early = AppInstance(pid: 50, launchDate: t, bundlePath: "a")
    let late = AppInstance(pid: 11, launchDate: t.addingTimeInterval(1), bundlePath: "b")
    checkEqual(SingleInstancePolicy.instanceToActivate(own: late, others: [early, late]), early)
}

test("single instance: three copies hand over to the oldest") {
    let t = Date(timeIntervalSince1970: 3_000)
    let a = AppInstance(pid: 300, launchDate: t, bundlePath: "a")
    let b = AppInstance(pid: 200, launchDate: t.addingTimeInterval(5), bundlePath: "b")
    let c = AppInstance(pid: 100, launchDate: t.addingTimeInterval(9), bundlePath: "c")
    checkEqual(SingleInstancePolicy.instanceToActivate(own: c, others: [c, b, a]), a)
    checkEqual(SingleInstancePolicy.instanceToActivate(own: b, others: [c, b, a]), a)
    checkEqual(SingleInstancePolicy.instanceToActivate(own: a, others: [c, b, a]), nil)
    checkEqual(SingleInstancePolicy.reopenNotificationName, "org.fnlm.etheraudio.app.reopen")
}

test("single instance: a login item launch does not open the routing window") {
    check(SingleInstancePolicy.shouldShowRunningCopy(launchedAsLoginItem: false), "from Finder: show it")
    check(!SingleInstancePolicy.shouldShowRunningCopy(launchedAsLoginItem: true), "at login: quiet")
}

// MARK: - Data of the bundle id before the rename (LegacyMigration.swift)

let legacyFrameKey = "NSWindow Frame EtherAudioRoutingWindow"

/// The keys and values of a [String: Any] as sorted "key=value" strings.
func describe(_ d: [String: Any]) -> [String] {
    d.map { "\($0.key)=\($0.value)" }.sorted()
}

test("legacy migration: constants") {
    checkEqual(LegacyMigration.legacyBundleID, "church.thebarn.etheraudio.app")
    checkEqual(LegacyMigration.doneKey, "LegacyDataMigrated")
    check(!LegacyMigration.legacyBundleID.hasPrefix("org.fnlm."), "the legacy id is the old one")
}

test("legacy migration: nothing to move, or already done") {
    checkEqual(describe(LegacyMigration.valuesToWrite(legacy: nil, current: [:])),
               ["LegacyDataMigrated=true"], "no old domain: only the flag")
    checkEqual(describe(LegacyMigration.valuesToWrite(legacy: [:], current: [:])),
               ["LegacyDataMigrated=true"], "empty old domain: only the flag")
    let old: [String: Any] = [legacyFrameKey: "1 2 3 4", LoginItemPolicy.defaultAppliedKey: true]
    check(LegacyMigration.valuesToWrite(legacy: old, current: [LegacyMigration.doneKey: true]).isEmpty,
          "flag set: nothing, ever again")
}

test("legacy migration: Open at Login was on (path recorded)") {
    let old: [String: Any] = [
        LoginItemPolicy.defaultAppliedKey: true,
        LoginItemPolicy.registeredPathKey: "/Applications/EtherAudio.app",
        legacyFrameKey: "841 75 1576 1329 0 0 2560 1410 ",
    ]
    let out = LegacyMigration.valuesToWrite(legacy: old, current: [:])
    checkEqual(describe(out), ["LegacyDataMigrated=true",
                               "NSWindow Frame EtherAudioRoutingWindow=841 75 1576 1329 0 0 2560 1410 "])
    // The new id is not registered yet, so the launch policy registers it.
    let applied = out[LoginItemPolicy.defaultAppliedKey] as? Bool ?? false
    checkEqual(LoginItemPolicy.launchAction(defaultApplied: applied, status: .notRegistered,
                                            bundlePath: "/Applications/EtherAudio.app",
                                            registeredPath: out[LoginItemPolicy.registeredPathKey] as? String),
               .register, "on before: registered for the new id")
    // Registered by a build folder copy: it was on as well.
    var fromBuild = old
    fromBuild[LoginItemPolicy.registeredPathKey] = "/Users/me/etheraudio/dist/root.noindex/Applications/EtherAudio.app"
    check(LegacyMigration.valuesToWrite(legacy: fromBuild, current: [:])[LoginItemPolicy.defaultAppliedKey] == nil,
          "build folder path: still counts as on")
}

test("legacy migration: Open at Login was turned off in the menu") {
    let old: [String: Any] = [LoginItemPolicy.defaultAppliedKey: true]
    let out = LegacyMigration.valuesToWrite(legacy: old, current: [:])
    checkEqual(describe(out), ["LegacyDataMigrated=true", "LoginItemDefaultApplied=true"])
    checkEqual(LoginItemPolicy.launchAction(defaultApplied: true, status: .notRegistered,
                                            bundlePath: "/Applications/EtherAudio.app", registeredPath: nil),
               .none, "off before: stays off")
    var emptyPath = old
    emptyPath[LoginItemPolicy.registeredPathKey] = ""
    checkEqual(LegacyMigration.valuesToWrite(legacy: emptyPath, current: [:])[LoginItemPolicy.defaultAppliedKey] as? Bool,
               true, "an empty path counts as none")
    // Never applied (the old app never ran from /Applications): first-launch default.
    let never: [String: Any] = [LoginItemPolicy.defaultAppliedKey: false, legacyFrameKey: "x"]
    checkEqual(describe(LegacyMigration.valuesToWrite(legacy: never, current: [:])),
               ["LegacyDataMigrated=true", "NSWindow Frame EtherAudioRoutingWindow=x"])
}

test("legacy migration: the new domain wins") {
    let old: [String: Any] = [
        LoginItemPolicy.defaultAppliedKey: true,
        legacyFrameKey: "old frame",
        "SomethingElse": 7,
        LegacyMigration.doneKey: false,
    ]
    let current: [String: Any] = [legacyFrameKey: "new frame", LoginItemPolicy.defaultAppliedKey: false]
    let out = LegacyMigration.valuesToWrite(legacy: old, current: current)
    checkEqual(describe(out), ["LegacyDataMigrated=true", "SomethingElse=7"])
}

test("legacy migration: writes once into a real defaults domain") {
    // A domain given as an absolute path is stored in that file (plus
    // ".plist") instead of ~/Library/Preferences, so the test leaves nothing
    // in the preferences of the Mac it runs on (which may hold a real
    // EtherAudio's). A domain name would leave an empty file there: cfprefsd
    // writes it back after removePersistentDomain.
    let fm = FileManager.default
    let dir = fm.temporaryDirectory.appendingPathComponent("ea-defaults-\(UUID().uuidString)", isDirectory: true)
    do {
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
    } catch {
        check(false, "could not create \(dir.path)")
        return
    }
    let domain = dir.appendingPathComponent("migration-test").path
    guard let defaults = UserDefaults(suiteName: domain) else {
        check(false, "could not open a defaults suite")
        try? fm.removeItem(at: dir)
        return
    }
    defer {
        defaults.removePersistentDomain(forName: domain)
        defaults.synchronize()
        try? fm.removeItem(at: dir)
    }
    defaults.removePersistentDomain(forName: domain)
    let old: [String: Any] = [
        LoginItemPolicy.defaultAppliedKey: true,
        LoginItemPolicy.registeredPathKey: "/Applications/EtherAudio.app",
        legacyFrameKey: "10 20 300 400 0 0 1440 900 ",
    ]
    let written = LegacyMigration.migrateDefaults(defaults: defaults, domainName: domain, legacy: old)
    checkEqual(written, ["LegacyDataMigrated", legacyFrameKey])
    checkEqual(defaults.string(forKey: legacyFrameKey), "10 20 300 400 0 0 1440 900 ")
    check(defaults.bool(forKey: LegacyMigration.doneKey), "flag written")
    check(defaults.object(forKey: LoginItemPolicy.defaultAppliedKey) == nil, "login flag not copied")
    // Idempotent: the window moved meanwhile; a second run changes nothing.
    defaults.set("5 5 500 500 0 0 1440 900 ", forKey: legacyFrameKey)
    checkEqual(LegacyMigration.migrateDefaults(defaults: defaults, domainName: domain, legacy: old), [])
    checkEqual(defaults.string(forKey: legacyFrameKey), "5 5 500 500 0 0 1440 900 ")
    // Running under the old id itself: nothing.
    checkEqual(LegacyMigration.migrateDefaults(defaults: defaults, domainName: LegacyMigration.legacyBundleID,
                                               legacy: old), [])
}

test("legacy migration: routing window data (WebKit folder)") {
    let fm = FileManager.default
    let base = fm.temporaryDirectory.appendingPathComponent("ea-webkit-\(UUID().uuidString)", isDirectory: true)
    defer { try? fm.removeItem(at: base) }
    let newID = "org.fnlm.etheraudio.app"
    let old = base.appendingPathComponent(LegacyMigration.legacyBundleID, isDirectory: true)
    let new = base.appendingPathComponent(newID, isDirectory: true)
    let storage = "WebsiteData/Default/abc/abc/LocalStorage/localstorage.sqlite3"
    // No old folder: nothing.
    try fm.createDirectory(at: base, withIntermediateDirectories: true)
    check(!LegacyMigration.migrateWebKitData(webKitDir: base, newBundleID: newID), "no old folder")
    check(!fm.fileExists(atPath: new.path), "nothing created")
    // Old folder: copied whole (the salt file must come along).
    try fm.createDirectory(at: old.appendingPathComponent("WebsiteData/Default/abc/abc/LocalStorage"),
                           withIntermediateDirectories: true)
    try Data("salt".utf8).write(to: old.appendingPathComponent("WebsiteData/Default/salt"))
    try Data("collapsed".utf8).write(to: old.appendingPathComponent(storage))
    check(LegacyMigration.migrateWebKitData(webKitDir: base, newBundleID: newID), "copied")
    checkEqual(try String(contentsOf: new.appendingPathComponent(storage), encoding: .utf8), "collapsed")
    checkEqual(try String(contentsOf: new.appendingPathComponent("WebsiteData/Default/salt"), encoding: .utf8), "salt")
    check(fm.fileExists(atPath: old.appendingPathComponent(storage).path), "old folder kept")
    // New folder exists: never overwritten.
    try Data("newer".utf8).write(to: new.appendingPathComponent(storage))
    check(!LegacyMigration.migrateWebKitData(webKitDir: base, newBundleID: newID), "not again")
    checkEqual(try String(contentsOf: new.appendingPathComponent(storage), encoding: .utf8), "newer")
    // The old id itself, or no id: nothing.
    check(!LegacyMigration.migrateWebKitData(webKitDir: base, newBundleID: LegacyMigration.legacyBundleID), "old id")
    check(!LegacyMigration.migrateWebKitData(webKitDir: base, newBundleID: ""), "no id")
}

// MARK: - 0.0.2 status (SPEC 7.8)

/// The status example of SPEC 7.8 (0.0.2), with a few values changed so
/// every line of the menu has something to show.
let v2StatusJSON = """
{
  "version": "0.0.2-alpha.6", "hostname": "foh-mac", "device_name": "foh-mac", "node_id": "3f9c2a1b7d4e6f80",
  "node_id_conflict": null,
  "interface": "en0", "ip": "192.168.1.20", "interface_error": null, "interface_wireless": false,
  "engine_state": 2, "sample_rate": 48000,
  "channels_play": 64, "channels_rec": 64,
  "channels_configured": { "outputs": 64, "inputs": 64 },
  "restart_pending": false,
  "rx_latency_ms": 5.0, "playout_latency_ms": 5.0,
  "latency": { "input_frames": 240, "output_frames": 240, "safety_offset_frames": 48 },
  "routing_locked": false, "config_revision": "5c1e0a9f3b2d4e61-12",
  "uptime_s": 12, "discovered_dropped": 0,
  "clock": { "mode": "auto", "role": "follower", "locked": true, "ptp_enabled": true, "identity": "00-11-22-FF-FE-33-44-55",
             "gm_identity": "00-1D-C1-FF-FE-12-34-56", "offset_ns": 120, "mean_path_delay_ns": 4100, "epoch": 0 },
  "driver": { "connected": true, "io_running": true, "channels_play": 64, "channels_rec": 64,
              "rec_latency_frames": 240, "play_latency_frames": 240, "updating": false, "in_sync": true },
  "tx_bandwidth_mbps": 9.6,
  "tx": [ { "id": "tx-1", "send": "tx-1", "part": 1, "name": "foh-mac 1-8", "enabled": true,
            "error": null, "warning": null, "dest": "239.69.20.1", "port": 5004, "channels": 8,
            "outputs": [1, 2, null, 4, 5, 6, 7, 8], "bandwidth_mbps": 9.6,
            "packets": 10, "bytes": 11920, "underruns": 1, "start_silence": 7, "skipped": 2, "send_errors": 3 } ],
  "rx": [ { "id": "ea-9b0e4d2c1a7f3e65-send-1#1", "source": "ea-9b0e4d2c1a7f3e65-send-1", "part": 1,
            "name": "Band 1-8", "enabled": true, "error": null, "warning": "Packets from another sender are being ignored.",
            "stale": true, "channels": 8, "inputs": [1, 2],
            "dest": "239.69.31.1", "port": 5004, "origin_ip": "192.168.1.31", "state": "receiving",
            "packets": 100, "bytes": 0, "written": 99, "lost": 1, "late": 2, "early": 3, "malformed": 4,
            "foreign": 5, "relocks": 6, "receiving": true } ],
  "routes": { "total": 24, "receiving": 22, "out_of_time": 0, "connecting": 0, "no_audio": 0, "waiting": 2, "error": 0 }
}
"""

test("decodes the 0.0.2 status") {
    let s = try decode(v2StatusJSON)
    checkEqual(s.version, "0.0.2-alpha.6")
    checkEqual(s.deviceName, "foh-mac")
    checkEqual(s.nodeId, "3f9c2a1b7d4e6f80")
    checkEqual(s.nodeIdConflict, nil)
    checkEqual(s.interfaceWireless, false)
    checkEqual(s.channelsConfigured, ChannelCounts(outputs: 64, inputs: 64))
    checkEqual(s.restartPending, false)
    checkEqual(s.rxLatencyMs, 5.0)
    checkEqual(s.playoutLatencyMs, 5.0)
    checkEqual(s.latency, LatencyFrames(inputFrames: 240, outputFrames: 240, safetyOffsetFrames: 48))
    checkEqual(s.latency?.inputMs, 6.0)
    checkEqual(s.latency?.outputMs, 6.0)
    checkEqual(s.routingLocked, false)
    checkEqual(s.configRevision, "5c1e0a9f3b2d4e61-12")
    checkEqual(s.driver.connected, true)
    checkEqual(s.driver.ioRunning, true)
    checkEqual(s.driver.channelsPlay, 64)
    checkEqual(s.driver.channelsRec, 64)
    checkEqual(s.driver.recLatencyFrames, 240)
    checkEqual(s.driver.playLatencyFrames, 240)
    checkEqual(s.driver.updating, false)
    checkEqual(s.driver.inSync, true)
    checkEqual(s.txBandwidthMbps, 9.6)
    checkEqual(s.tx.count, 1)
    checkEqual(s.tx[0].send, "tx-1")
    checkEqual(s.tx[0].part, 1)
    checkEqual(s.tx[0].firstChannel, 0, "first_channel is optional")
    checkEqual(s.tx[0].outputs, [1, 2, nil, 4, 5, 6, 7, 8])
    checkEqual(s.tx[0].bandwidthMbps, 9.6)
    checkEqual(s.tx[0].underruns, 1)
    checkEqual(s.tx[0].startSilence, 7)
    checkEqual(s.tx[0].skipped, 2)
    checkEqual(s.tx[0].sendErrors, 3)
    checkEqual(s.rx.count, 1)
    checkEqual(s.rx[0].source, "ea-9b0e4d2c1a7f3e65-send-1")
    checkEqual(s.rx[0].part, 1)
    checkEqual(s.rx[0].stale, true)
    checkEqual(s.rx[0].inputs, [1, 2])
    checkEqual(s.rx[0].originIp, "192.168.1.31")
    checkEqual(s.rx[0].state, "receiving")
    checkEqual(s.rx[0].written, 99)
    checkEqual(s.rx[0].foreign, 5)
    checkEqual(s.rx[0].relocks, 6)
    checkEqual(s.rx[0].warning, "Packets from another sender are being ignored.")
    checkEqual(s.routes, RouteCounts(total: 24, receiving: 22, waiting: 2))
    checkEqual(s.configuredCounts, ChannelCounts(outputs: 64, inputs: 64))
    // Round trip keeps every value and the SPEC field names.
    let data = try JSONEncoder().encode(s)
    checkEqual(try JSONDecoder().decode(EngineStatus.self, from: data), s)
    let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
    for key in ["device_name", "node_id", "interface_wireless", "channels_configured", "restart_pending",
                "rx_latency_ms", "playout_latency_ms", "latency", "routing_locked", "config_revision",
                "tx_bandwidth_mbps", "routes"] {
        check(object[key] != nil, "missing key \(key)")
    }
}

test("a 0.0.1 status still decodes, without the 0.0.2 fields") {
    let s = try decode(fullStatusJSON)
    checkEqual(s.channelsConfigured, nil)
    checkEqual(s.rxLatencyMs, nil)
    checkEqual(s.latency, nil)
    checkEqual(s.routes, nil)
    checkEqual(s.driver.inSync, nil)
    checkEqual(s.routingLocked, false)
    checkEqual(s.nodeIdConflict, nil)
    checkEqual(s.tx[0].firstChannel, 1)
    checkEqual(s.configuredCounts, ChannelCounts(outputs: 64, inputs: 64))
    let p = StatusPresenter.present(.online(s, at: Date()))
    check(!p.lines.contains { $0.hasPrefix("Device:") }, "no device line for a 0.0.1 engine")
    check(!p.lines.contains { $0.hasPrefix("Receive buffer:") }, "no buffer line for a 0.0.1 engine")
    check(!p.lines.contains { $0.hasPrefix("Routes:") }, "no routes line for a 0.0.1 engine")
    var w = DeviceSyncWatch()
    checkEqual(w.update(.online(s, at: Date()), now: Date().addingTimeInterval(100)), false)
}

test("mistyped 0.0.2 fields fall back") {
    let s = try decode("""
    { "channels_configured": "64x64", "rx_latency_ms": "5", "latency": [], "routes": 3,
      "node_id_conflict": { "other_ip": 5 }, "driver": { "in_sync": "yes", "channels_play": 32.0 },
      "tx": [ { "outputs": [1, "x"] } ] }
    """)
    checkEqual(s.channelsConfigured, nil)
    checkEqual(s.rxLatencyMs, nil)
    checkEqual(s.latency, nil)
    checkEqual(s.routes, nil)
    checkEqual(s.nodeIdConflict, NodeIdConflict(otherIp: "", otherName: ""))
    checkEqual(s.driver.inSync, nil)
    checkEqual(s.driver.channelsPlay, 32)
    checkEqual(s.tx[0].outputs, [], "a mistyped list falls back to empty")
}

test("present the 0.0.2 status") {
    let s = try decode(v2StatusJSON)
    let p = StatusPresenter.present(.online(s, at: Date()))
    checkEqual(p.health, .ok)
    checkEqual(p.symbolName, StatusPresenter.okSymbol)
    checkEqual(p.lines, [
        "Engine: running · v0.0.2-alpha.6 · up 12s",
        "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset 120 ns",
        "Driver: running",
        "Network: en0 · 192.168.1.20",
        "Device: 64 outputs, 64 inputs",
        "Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)",
        "Sending: 1 stream, about 9.6 Mbit/s",
        "Routes: 22 receiving, 2 waiting for source",
    ])
}

test("present restart pending, lock, identity conflict, Wi-Fi and not in sync") {
    var s = try decode(v2StatusJSON)
    s.channelsConfigured = ChannelCounts(outputs: 128, inputs: 32)
    s.restartPending = true
    s.routingLocked = true
    s.interfaceWireless = true
    s.nodeIdConflict = NodeIdConflict(otherIp: "192.168.1.32", otherName: "copy-mac")
    let p = StatusPresenter.present(.online(s, at: Date()), deviceNotInSync: true)
    checkEqual(p.health, .ok, "these are shown as text, not as a warning icon")
    checkEqual(p.lines, [
        "Engine: running · v0.0.2-alpha.6 · up 12s",
        "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset 120 ns",
        "Driver: running",
        "Network: en0 · 192.168.1.20 (Wi-Fi)",
        "Device: 128 outputs, 32 inputs (restarting…)",
        "Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)",
        "Sending: 1 stream, about 9.6 Mbit/s",
        "Routes: 22 receiving, 2 waiting for source",
        "Routing is locked",
        "Another Mac uses this Mac's EtherAudio identity. See Settings.",
        "Audio device has not picked up the change",
    ])
    // Not pending: the running counts are shown.
    s.restartPending = false
    s.channelsPlay = 1
    s.channelsRec = 2
    checkEqual(StatusPresenter.deviceText(s), "Device: 1 output, 2 inputs")
}

test("clock warnings: decoded and shown as short lines; PTP off") {
    // Up to 0.0.2-alpha.2 the clock had no warnings: none shown.
    let plain = try decode(v2StatusJSON)
    checkEqual(plain.clock.warnings, [])
    checkEqual(plain.clock.ptpEnabled, true)
    checkEqual(try decode(fullStatusJSON).clock.ptpEnabled, nil, "0.0.1 status: not sent")

    let other = "Another clock leader is on the network. Set Clock role to Automatic."
    let stopped = "The network clock leader stopped sending time messages. This Mac keeps the last measured rate until they come back."
    let json = v2StatusJSON.replacingOccurrences(
        of: "\"mean_path_delay_ns\": 4100, \"epoch\": 0 }",
        with: "\"mean_path_delay_ns\": 4100, \"epoch\": 0, \"warnings\": [\"\(other)\", \"\(stopped)\", 7] }")
    check(json != v2StatusJSON, "fixture replacement must apply")
    let s = try decode(json)
    checkEqual(s.clock.warnings, [], "a mistyped list falls back to empty")
    var t = try decode(v2StatusJSON)
    t.clock.warnings = [other, stopped, "  "]
    let p = StatusPresenter.present(.online(t, at: Date()))
    checkEqual(p.lines[1], "Clock: PTP locked · GM 00-1D-C1-FF-FE-12-34-56 · offset 120 ns")
    checkEqual(p.lines[2], "Clock warning: Another clock leader is on the network. Set Clock role to Automatic.",
               "short enough: the whole warning")
    checkEqual(p.lines[3], "Clock warning: The network clock leader stopped sending time messages.",
               "long: its first sentence")
    checkEqual(p.lines[4], "Driver: running", "blank warnings are dropped")
    checkEqual(p.health, .ok, "clock warnings are text, not a warning icon")

    t.clock.ptpEnabled = false
    t.clock.role = "freerun"
    t.clock.locked = false
    t.clock.warnings = ["PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?). EtherAudio tries again every 5 seconds, and clock settings apply when it starts."]
    let off = StatusPresenter.present(.online(t, at: Date()))
    checkEqual(Array(off.lines[1...2]), [
        "Clock: PTP off (this Mac's own clock)",
        "Clock warning: PTP is off: UDP port 319 is in use by another program (Dante Virtual Soundcard?).",
    ])
}

test("network check warnings (SPEC 7.8 network_check, 0.0.2-alpha.5)") {
    checkEqual(try decode(v2StatusJSON).networkCheck, nil, "older engine: no network_check")
    checkEqual(StatusPresenter.networkWarningLines(nil), [])

    let half = "The network link runs at half duplex. Set the switch port and this Mac to automatic speed and duplex, or replace the cable."
    let snoop = #"Audio from \"Band 1-8\" stopped about 4 minutes after it started."#  // JSON-escaped quotes
    let json = v2StatusJSON.replacingOccurrences(
        of: "\"version\": \"0.0.2-alpha.6\",",
        with: "\"version\": \"0.0.2-alpha.6\", \"network_check\": { \"state\": \"checked\", \"warnings\": [\"\(snoop)\", 7, \"\(half)\"], \"worst\": \"bad\", \"qos\": \"dante\", \"querier\": \"querier\", \"refresh\": \"active\", \"checked_s_ago\": 1 },")
    check(json != v2StatusJSON, "fixture replacement must apply")
    let s = try decode(json)
    let n = s.networkCheck
    checkEqual(n?.state, "checked")
    checkEqual(n?.warnings.count, 2, "a non-string entry is skipped, the others kept")
    checkEqual(n?.worst, "bad")
    checkEqual(n?.qos, "dante")
    checkEqual(n?.querier, "querier")
    checkEqual(n?.refresh, "active")
    let p = StatusPresenter.present(.online(s, at: Date()))
    guard let i = p.lines.firstIndex(where: { $0.hasPrefix("Network: ") }) else {
        check(false, "network line: \(p.lines)"); return
    }
    checkEqual(Array(p.lines[(i + 1)...(i + 2)]), [
        "Network warning: Audio from \"Band 1-8\" stopped about 4 minutes after it started.",
        "Network warning: The network link runs at half duplex.",
    ], "after the network line; a long warning is cut to its first sentence")
    checkEqual(p.health, .ok, "network warnings are text, not a warning icon")

    var many = NetworkCheckStatus()
    many.warnings = ["One.", "  ", "Two.", "Three.", "Four."]
    checkEqual(StatusPresenter.networkWarningLines(many),
               ["Network warning: One.", "Network warning: Two."], "at most 3 entries, blank ones dropped")
    let starting = try decode(v2StatusJSON.replacingOccurrences(
        of: "\"version\": \"0.0.2-alpha.6\",",
        with: "\"version\": \"0.0.2-alpha.6\", \"network_check\": { \"state\": \"starting\", \"warnings\": [], \"worst\": null },"))
    checkEqual(starting.networkCheck?.state, "starting")
    checkEqual(StatusPresenter.networkWarningLines(starting.networkCheck), [])
}

test("receive buffer line formats") {
    var s = try decode(v2StatusJSON)
    s.rxLatencyMs = 7.5
    s.latency = LatencyFrames(inputFrames: 360, outputFrames: 240, safetyOffsetFrames: 48)
    checkEqual(StatusPresenter.receiveBufferText(s), "Receive buffer: 7.5 ms (apps see 8.5 ms in, 6.0 ms out)")
    s.rxLatencyMs = 0.25
    s.latency = nil
    checkEqual(StatusPresenter.receiveBufferText(s), "Receive buffer: 0.25 ms")
    s.rxLatencyMs = nil
    checkEqual(StatusPresenter.receiveBufferText(s), nil)
    checkEqual(StatusPresenter.formatMs(5), "5")
    checkEqual(StatusPresenter.formatMs(100), "100")
    checkEqual(StatusPresenter.formatMs(2.5), "2.5")
    checkEqual(StatusPresenter.formatMs(0.25), "0.25")
    checkEqual(StatusPresenter.formatMs(3.333), "3.33")
    checkEqual(StatusPresenter.formatMs(.nan), "-")
}

test("routes line lists only nonzero states") {
    checkEqual(StatusPresenter.routesText(RouteCounts()), nil, "no routes, no line")
    checkEqual(StatusPresenter.routesText(RouteCounts(total: 8, receiving: 8)), "Routes: 8 receiving")
    checkEqual(StatusPresenter.routesText(RouteCounts(total: 9, receiving: 0, outOfTime: 2, connecting: 1,
                                                      noAudio: 1, waiting: 2, error: 1)),
               "Routes: 0 receiving, 1 connecting, 2 out of time, 1 no audio, 2 waiting for source, 1 error")
    checkEqual(StatusPresenter.routesText(RouteCounts(total: 3, receiving: 1, error: 2)),
               "Routes: 1 receiving, 2 errors")
}

test("sending line") {
    checkEqual(StatusPresenter.sendingText([], bandwidth: 0), "Sending: nothing")
    var on = TxStreamStatus()
    on.enabled = true
    var off = TxStreamStatus()
    off.enabled = false
    checkEqual(StatusPresenter.sendingText([on, on, on, on], bandwidth: 38.6),
               "Sending: 4 streams, about 38.6 Mbit/s")
    checkEqual(StatusPresenter.sendingText([on, off], bandwidth: 9.6),
               "Sending: 1 of 2 streams, about 9.6 Mbit/s")
    checkEqual(StatusPresenter.sendingText([off], bandwidth: 0), "Sending: 0 of 1 stream")
}

test("device sync watch: warning after 15 s connected and not in sync") {
    var s = try decode(v2StatusJSON)
    s.driver.inSync = false
    let t0 = Date(timeIntervalSince1970: 1_000)
    var w = DeviceSyncWatch()
    checkEqual(w.update(.online(s, at: t0), now: t0), false)
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(14.9)), false)
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(15)), true)
    checkEqual(w.outOfSyncSince, t0)
    // Back in sync: the period ends.
    s.driver.inSync = true
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(16)), false)
    checkEqual(w.outOfSyncSince, nil)
    // A new period starts from scratch.
    s.driver.inSync = false
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(20)), false)
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(34)), false)
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(35)), true)
    // Driver not connected (engine restarting, driver remapping): no warning.
    s.driver.connected = false
    checkEqual(w.update(.online(s, at: t0), now: t0.addingTimeInterval(60)), false)
    s.driver.connected = true
    checkEqual(w.update(.offline(reason: "x", since: t0), now: t0.addingTimeInterval(61)), false)
    checkEqual(w.update(.connecting, now: t0.addingTimeInterval(62)), false)
    checkEqual(w.outOfSyncSince, nil)
}

// MARK: - Control menus (SPEC 10)

test("device channels presets and check mark") {
    checkEqual(MenuModel.channelPresets.map { $0.title },
               ["2 x 2", "8 x 8", "16 x 16", "32 x 32", "64 x 64 (default)", "128 x 128", "256 x 256"])
    checkEqual(MenuModel.checkedChannelPreset(ChannelCounts(outputs: 64, inputs: 64)), 4)
    checkEqual(MenuModel.checkedChannelPreset(ChannelCounts(outputs: 2, inputs: 2)), 0)
    checkEqual(MenuModel.checkedChannelPreset(ChannelCounts(outputs: 256, inputs: 256)), 6)
    checkEqual(MenuModel.checkedChannelPreset(ChannelCounts(outputs: 128, inputs: 32)), nil)
    checkEqual(MenuModel.checkedChannelPreset(nil), nil)
    checkEqual(MenuModel.channelsMenuTitle(ChannelCounts(outputs: 64, inputs: 64)), "Device Channels")
    checkEqual(MenuModel.channelsMenuTitle(ChannelCounts(outputs: 128, inputs: 32)),
               "Device Channels (custom: 128 x 32)")
    checkEqual(MenuModel.channelsMenuTitle(nil), "Device Channels")
    // The menu checks the configured counts while a restart is pending.
    var s = try decode(v2StatusJSON)
    s.channelsConfigured = ChannelCounts(outputs: 32, inputs: 32)
    s.restartPending = true
    checkEqual(MenuModel.checkedChannelPreset(s.configuredCounts), 3)
}

test("device channels confirmation and 409 conflict text") {
    let (message, info) = MenuModel.channelChangeQuestion(outputs: 128, inputs: 32)
    checkEqual(message, "Change EtherAudio to 128 outputs and 32 inputs?")
    checkEqual(info, "EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. "
               + "Apps using EtherAudio may need to be restarted.")
    checkEqual(MenuModel.channelChangeQuestion(outputs: 1, inputs: 1).0,
               "Change EtherAudio to 1 output and 1 input?")

    let body = """
    { "error": "Some routes and sends use channels that would no longer exist.",
      "conflicts": { "routes": [65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76],
                     "send_outputs": [ { "send": "send-2", "outputs": [70, 71] } ],
                     "names": { "outputs": 0, "inputs": 0 } } }
    """
    let r = APIResponse(status: 409, body: Data(body.utf8), errorMessage: nil)
    let decoded = r.decode(ChannelConflictResponse.self)
    checkEqual(decoded?.error, "Some routes and sends use channels that would no longer exist.")
    guard let c = decoded?.conflicts else {
        check(false, "conflicts must decode")
        return
    }
    checkEqual(c.routes.count, 12)
    checkEqual(c.sendOutputs, [ChannelConflicts.SendOutputs(send: "send-2", outputs: [70, 71])])
    checkEqual(MenuModel.conflictText(c), "12 routes and 2 send channels use channels that would no longer exist.")
    checkEqual(MenuModel.conflictText(ChannelConflicts(
        routes: [65], sendOutputs: [], names: .init(outputs: 0, inputs: 0))),
        "1 route uses channels that would no longer exist.")
    checkEqual(MenuModel.conflictText(ChannelConflicts(
        routes: [65, 66], sendOutputs: [.init(send: "a", outputs: [70]), .init(send: "b", outputs: [71, 72])],
        names: .init(outputs: 2, inputs: 1))),
        "2 routes, 3 send channels and 3 channel names use channels that would no longer exist.")
    checkEqual(MenuModel.conflictText(ChannelConflicts(
        routes: [], sendOutputs: [], names: .init(outputs: 0, inputs: 0))),
        "Some routes and sends use channels that would no longer exist.")
}

test("receive buffer presets, check mark and custom title") {
    checkEqual(MenuModel.bufferPresets.map(MenuModel.bufferTitle),
               ["3 ms", "5 ms (default)", "10 ms", "20 ms", "50 ms"])
    checkEqual(MenuModel.checkedBufferPreset(5), 1)
    checkEqual(MenuModel.checkedBufferPreset(5.0000000001), 1)
    checkEqual(MenuModel.checkedBufferPreset(50), 4)
    checkEqual(MenuModel.checkedBufferPreset(7.5), nil)
    checkEqual(MenuModel.checkedBufferPreset(nil), nil)
    checkEqual(MenuModel.bufferMenuTitle(5), "Receive Buffer")
    checkEqual(MenuModel.bufferMenuTitle(7.5), "Receive Buffer (custom: 7.5 ms)")
    checkEqual(MenuModel.bufferMenuTitle(0.25), "Receive Buffer (custom: 0.25 ms)")
    checkEqual(MenuModel.bufferMenuTitle(nil), "Receive Buffer")
    checkEqual(MenuModel.bufferNote, "Larger survives a busier network; smaller cuts delay.")
}

test("preset load question from the dry run") {
    let json = """
    { "added": 10, "removed": 3, "replaced": 2, "unchanged": 5,
      "missing": [ { "input": 1, "source": "aes67-1", "channel": 1 },
                   { "input": 2, "source": "aes67-1", "channel": 2 },
                   { "input": 3, "source": "ea-x-send-1", "channel": 1 } ] }
    """
    guard let r = APIResponse(status: 200, body: Data(json.utf8), errorMessage: nil)
        .decode(PresetApplyResult.self) else {
        check(false, "dry run result must decode")
        return
    }
    checkEqual(r.added, 10)
    checkEqual(r.replaced, 2)
    checkEqual(r.unchanged, 5)
    checkEqual(r.missing.count, 3)
    checkEqual(r.missing[2], RouteRef(input: 3, source: "ea-x-send-1", channel: 1))
    checkEqual(MenuModel.presetLoadQuestion(name: "Sunday", result: r),
               "Load preset Sunday? 12 routes change, 3 are removed, 2 sources are missing.")
    checkEqual(MenuModel.presetLoadQuestion(
        name: "Sunday", result: PresetApplyResult(added: 1, removed: 1, replaced: 0, unchanged: 0, missing: [])),
        "Load preset Sunday? 1 route changes, 1 is removed.")
    checkEqual(MenuModel.presetLoadQuestion(
        name: "Wed", result: PresetApplyResult(added: 0, removed: 2, replaced: 0, unchanged: 4,
                                              missing: [RouteRef(input: 1, source: "k", channel: 1)])),
        "Load preset Wed? 2 routes are removed, 1 source is missing.")
    checkEqual(MenuModel.presetLoadQuestion(
        name: "Same", result: PresetApplyResult(added: 0, removed: 0, replaced: 0, unchanged: 8, missing: [])),
        "Load preset Same? The routing already matches it.")
    checkEqual(MenuModel.presetReplaceQuestion(name: "Sunday"), "Replace preset Sunday?")
}

test("preset list decodes in the engine's order") {
    let json = """
    { "presets": [ { "name": "Sunday 2", "saved_unix_ms": 1765500000000, "routes": 12 },
                   { "name": "Sunday 10", "saved_unix_ms": 1765500000001, "routes": 1 },
                   { "name": "", "routes": 1 } ] }
    """
    let list = APIResponse(status: 200, body: Data(json.utf8), errorMessage: nil).decode(PresetList.self)
    checkEqual(list?.presets, [PresetSummary(name: "Sunday 2", savedUnixMs: 1765500000000, routes: 12),
                               PresetSummary(name: "Sunday 10", savedUnixMs: 1765500000001, routes: 1)])
    checkEqual(APIResponse(status: 200, body: Data("{}".utf8), errorMessage: nil)
        .decode(PresetList.self)?.presets, [])
    checkEqual(MenuModel.cleanPresetName("  Sunday \n"), "Sunday")
    checkEqual(MenuModel.cleanPresetName("   "), nil)
    checkEqual(MenuModel.cleanPresetName("a/b"), nil)
}

test("restart Core Audio texts") {
    checkEqual(MenuModel.restartCoreAudioScript,
               "do shell script \"/usr/bin/killall coreaudiod\" with administrator privileges")
    check(MenuModel.restartCoreAudioExplanation.contains("administrator password"), "explains the prompt")
    checkEqual(MenuModel.restartCoreAudioFailure(errorNumber: -128, message: "User canceled."),
               "The password prompt was cancelled, so Core Audio was not restarted.")
    checkEqual(MenuModel.restartCoreAudioFailure(errorNumber: 1, message: "No matching processes"),
               "Core Audio could not be restarted: No matching processes")
    checkEqual(MenuModel.restartCoreAudioFailure(errorNumber: nil, message: nil),
               "Core Audio could not be restarted.")
}

test("routing window links open the right tab") {
    let base = URL(string: "http://127.0.0.1:47800/")!
    checkEqual(MenuModel.routingURL(base: base, tab: .receive).absoluteString, "http://127.0.0.1:47800/#receive")
    checkEqual(MenuModel.routingURL(base: base, tab: .send).absoluteString, "http://127.0.0.1:47800/#send")
    checkEqual(MenuModel.routingURL(base: base, tab: .settings).absoluteString, "http://127.0.0.1:47800/#settings")
    let bare = URL(string: "http://localhost:47800")!
    checkEqual(MenuModel.routingURL(base: bare, tab: .presets).absoluteString, "http://localhost:47800/#presets")
}

// MARK: - API requests (SPEC 7.8, 10)

/// Decodes a request body as a JSON object.
func jsonObject(_ data: Data?) -> [String: Any] {
    guard let d = data, let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return [:] }
    return o
}

test("requests: path, method, headers, no Origin") {
    let base = URL(string: "http://127.0.0.1:47800/")!
    let body = try JSONEncoder().encode(LockBody(locked: true))
    let r = APIClient.makeRequest(baseURL: base, method: .put, path: ["lock"], body: body)
    checkEqual(r.url?.absoluteString, "http://127.0.0.1:47800/api/v1/lock")
    checkEqual(r.httpMethod, "PUT")
    checkEqual(r.value(forHTTPHeaderField: "Content-Type"), "application/json")
    checkEqual(r.value(forHTTPHeaderField: "Origin"), nil)
    checkEqual(jsonObject(r.httpBody)["locked"] as? Bool, true)

    let get = APIClient.makeRequest(baseURL: URL(string: "http://127.0.0.1:47800")!, method: .get,
                                    path: ["presets"], body: nil)
    checkEqual(get.url?.absoluteString, "http://127.0.0.1:47800/api/v1/presets")
    checkEqual(get.httpMethod, "GET")
    checkEqual(get.value(forHTTPHeaderField: "Content-Type"), nil, "no body, no content type")
    checkEqual(get.httpBody, nil)

    let apply = APIClient.makeRequest(baseURL: base, method: .post,
                                      path: ["presets", "Sunday 9:30 / Ü?#%", "apply"], body: Data("{}".utf8))
    checkEqual(apply.url?.absoluteString,
               "http://127.0.0.1:47800/api/v1/presets/Sunday%209%3A30%20%2F%20%C3%9C%3F%23%25/apply")
    checkEqual(APIClient.encodePathComponent("ea-3f9c2a1b7d4e6f80-send.1_x~"), "ea-3f9c2a1b7d4e6f80-send.1_x~")
}

test("request bodies use the SPEC field names") {
    let e = JSONEncoder()
    let channels = jsonObject(try e.encode(ChannelsBody(outputs: 128, inputs: 32, prune: nil)))
    checkEqual(channels["outputs"] as? Int, 128)
    checkEqual(channels["inputs"] as? Int, 32)
    check(channels["prune"] == nil, "prune omitted unless set")
    checkEqual(channels.count, 2)
    let pruned = jsonObject(try e.encode(ChannelsBody(outputs: 8, inputs: 8, prune: true)))
    checkEqual(pruned["prune"] as? Bool, true)

    let latency = jsonObject(try e.encode(LatencyBody(rxLatencyMs: 10, playoutLatencyMs: nil)))
    checkEqual(latency["rx_latency_ms"] as? Double, 10)
    checkEqual(latency.count, 1)

    let dry = jsonObject(try e.encode(PresetApplyBody(dryRun: true)))
    checkEqual(dry["dry_run"] as? Bool, true)
    checkEqual(jsonObject(try e.encode(PresetApplyBody(dryRun: nil))).count, 0, "apply sends {}")

    let save = jsonObject(try e.encode(PresetSaveBody(name: "Sunday", replace: nil)))
    checkEqual(save["name"] as? String, "Sunday")
    checkEqual(save.count, 1)
    checkEqual(jsonObject(try e.encode(PresetSaveBody(name: "Sunday", replace: true)))["replace"] as? Bool, true)
}

test("responses: engine errors verbatim, 423 included") {
    let url = URL(string: "http://127.0.0.1:47800/api/v1/lock")!
    func http(_ code: Int) -> HTTPURLResponse? {
        HTTPURLResponse(url: url, statusCode: code, httpVersion: "HTTP/1.1", headerFields: nil)
    }
    let ok = APIClient.interpret(data: Data("{\"locked\":true}".utf8), response: http(200), error: nil)
    check(ok.isSuccess, "200 is success")
    checkEqual(ok.errorMessage, nil)
    checkEqual(ok.decode(LockState.self), LockState(locked: true))

    let locked = "Routing is locked. Unlock it in Settings or from the EtherAudio menu."
    let r423 = APIClient.interpret(data: Data("{\"error\": \"\(locked)\"}".utf8), response: http(423), error: nil)
    check(!r423.isSuccess, "423 is a failure")
    checkEqual(r423.status, 423)
    checkEqual(r423.errorMessage, locked)

    let r500 = APIClient.interpret(data: Data("oops".utf8), response: http(500), error: nil)
    checkEqual(r500.errorMessage, "The EtherAudio engine answered with error 500.")

    let ctl = APIClient.interpret(data: Data("{\"error\": \"a\\u0007b\"}".utf8), response: http(400), error: nil)
    checkEqual(ctl.errorMessage, "a b", "control characters replaced")

    let down = APIClient.interpret(data: nil, response: nil, error: URLError(.cannotConnectToHost))
    checkEqual(down.status, 0)
    checkEqual(down.errorMessage, "The EtherAudio engine is not running. Check that etheraudiod is allowed "
               + "under System Settings > General > Login Items > Allow in the Background.")
    let slow = APIClient.interpret(data: nil, response: nil, error: URLError(.timedOut))
    checkEqual(slow.errorMessage, "The EtherAudio engine did not answer in time.")
}

test("no em dash in any text the presenter or the menus produce") {
    let emDash = "\u{2014}"
    var texts: [String] = []
    for json in [fullStatusJSON, v2StatusJSON] {
        let s = try decode(json)
        texts += StatusPresenter.present(.online(s, at: Date()), deviceNotInSync: true).lines
    }
    texts += StatusPresenter.present(.offline(reason: "x", since: Date(timeIntervalSince1970: 0))).lines
    texts += MenuModel.channelPresets.map { $0.title }
    texts += MenuModel.bufferPresets.map(MenuModel.bufferTitle)
    texts += [MenuModel.bufferNote, MenuModel.restartCoreAudioExplanation, MenuModel.restartCoreAudioQuestion,
              MenuModel.channelChangeQuestion(outputs: 2, inputs: 2).1, StatusPresenter.notInSyncLine,
              StatusPresenter.nodeConflictLine, StatusPresenter.lockedLine]
    for t in texts {
        check(!t.contains(emDash), "em dash in \(t)")
    }
}

// MARK: - Real engine captures (Tests/fixtures, Tests/capture-fixtures.sh)

/// Directory of the JSON captured from a real etheraudiod: the first
/// command-line argument (run-tests.sh passes it), else next to this file.
let fixturesDir: URL = {
    if CommandLine.arguments.count > 1 {
        return URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
    }
    return URL(fileURLWithPath: "\(#filePath)").deletingLastPathComponent()
        .appendingPathComponent("fixtures", isDirectory: true)
}()

/// A captured engine answer as the app sees it after `APIClient.interpret`:
/// the HTTP status the capture recorded (`_http_status`) and the body.
func captured(_ name: String) throws -> APIResponse {
    let url = fixturesDir.appendingPathComponent("engine-\(name).json")
    let data = try Data(contentsOf: url)
    let code = (jsonObject(data)["_http_status"] as? Int) ?? 200
    let response = HTTPURLResponse(url: URL(string: "http://127.0.0.1:47800/")!, statusCode: code,
                                   httpVersion: "HTTP/1.1", headerFields: nil)
    return APIClient.interpret(data: data, response: response, error: nil)
}

/// A captured status, through the poller's own interpretation.
func capturedStatus(_ name: String) throws -> EngineStatus {
    let data = try Data(contentsOf: fixturesDir.appendingPathComponent("engine-\(name).json"))
    let response = HTTPURLResponse(url: URL(string: "http://127.0.0.1:47800/api/v1/status")!, statusCode: 200,
                                   httpVersion: "HTTP/1.1", headerFields: nil)
    switch StatusClient.interpret(data: data, response: response, error: nil) {
    case .success(let s): return s
    case .failure(let e): throw e
    }
}

/// The workspace version the captures came from (they must be current).
func workspaceVersion() -> String? {
    let cargo = fixturesDir.deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("Cargo.toml")
    guard let text = try? String(contentsOf: cargo, encoding: .utf8) else { return nil }
    var inPackage = false
    for raw in text.split(separator: "\n") {
        let line = raw.trimmingCharacters(in: .whitespaces)
        if line.hasPrefix("[") { inPackage = line == "[workspace.package]"; continue }
        if inPackage, line.hasPrefix("version"), let q1 = line.firstIndex(of: "\"") {
            let rest = line[line.index(after: q1)...]
            if let q2 = rest.firstIndex(of: "\"") { return String(rest[..<q2]) }
        }
    }
    return nil
}

test("captures: default status of a fresh engine") {
    let s = try capturedStatus("status-default")
    if let v = workspaceVersion() {
        checkEqual(s.version, v, "captures are from the current workspace version (rerun capture-fixtures.sh)")
    }
    checkEqual(s.channelsPlay, 64)
    checkEqual(s.channelsRec, 64)
    checkEqual(s.configuredCounts, ChannelCounts(outputs: 64, inputs: 64))
    checkEqual(s.restartPending, false)
    checkEqual(s.rxLatencyMs, 5)
    checkEqual(s.playoutLatencyMs, 5)
    checkEqual(s.latency, LatencyFrames(inputFrames: 240, outputFrames: 240, safetyOffsetFrames: 48))
    checkEqual(s.routes?.total, 0)
    checkEqual(s.routingLocked, false)
    check(s.nodeIdConflict == nil, "no identity conflict")
    checkEqual(s.tx.count, 1, "the initial send has one part")
    checkEqual(s.tx.first?.part, 1)
    checkEqual(s.tx.first?.outputs, [1, 2, 3, 4, 5, 6, 7, 8].map { Optional($0) })
    checkEqual(s.driver.connected, false, "no driver on Linux")

    let p = StatusPresenter.present(.online(s, at: Date()))
    check(p.lines.contains("Device: 64 outputs, 64 inputs"), "device line: \(p.lines)")
    check(p.lines.contains("Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)"), "buffer line: \(p.lines)")
    check(p.lines.contains("Driver: not loaded"), "driver line: \(p.lines)")
    check(!p.lines.contains { $0.hasPrefix("Routes:") }, "no routes line without routes")
    check(!p.lines.contains(StatusPresenter.lockedLine), "not locked")
    checkEqual(MenuModel.checkedChannelPreset(s.configuredCounts), 4, "64 x 64 checked")
    checkEqual(MenuModel.checkedBufferPreset(s.rxLatencyMs), 1, "5 ms checked")
    checkEqual(MenuModel.bufferMenuTitle(s.rxLatencyMs), "Receive Buffer")
}

test("captures: a 32-channel send routed to 32 inputs") {
    let s = try capturedStatus("status-routes")
    checkEqual(s.tx.count, 5, "send-1 (1 part) and Stage Mix 1-32 (4 parts)")
    let stage = s.tx.filter { $0.name.hasPrefix("Stage Mix") }.map { $0.name }
    checkEqual(stage, ["Stage Mix 1-8", "Stage Mix 9-16", "Stage Mix 17-24", "Stage Mix 25-32"])
    checkEqual(s.routes?.total, 32)
    checkEqual(s.rx.count, 4, "one subscription per part")
    checkEqual(s.rx.first?.inputs, [33, 34, 35, 36, 37, 38, 39, 40])
    let p = StatusPresenter.present(.online(s, at: Date()))
    let routes = p.lines.first { $0.hasPrefix("Routes:") }
    check(routes != nil && routes!.hasPrefix("Routes: "), "routes line: \(p.lines)")
    check(p.lines.contains { $0.hasPrefix("Sending: 5 streams, about 48.") }, "sending line: \(p.lines)")
}

test("captures: presets list, save, replace question, dry run") {
    let saved = try captured("preset-saved")
    checkEqual(saved.status, 201)
    check(saved.isSuccess, "201 is success")
    let exists = try captured("preset-exists")
    checkEqual(exists.status, 409, "saving an existing name asks to replace")
    check(exists.errorMessage?.contains("Sunday") == true, "engine message kept: \(exists.errorMessage ?? "")")

    let list = try captured("presets").decode(PresetList.self)
    checkEqual(list?.presets.map { $0.name }, ["Sunday"])
    checkEqual(list?.presets.first?.routes, 32)

    let dry = try captured("preset-dry-run").decode(PresetApplyResult.self)
    check(dry != nil, "dry-run result decodes")
    if let d = dry {
        checkEqual(d.added, 3)
        checkEqual(d.unchanged, 29)
        checkEqual(MenuModel.presetLoadQuestion(name: "Sunday", result: d), "Load preset Sunday? 3 routes change.")
    }
}

test("captures: channel-count conflict and change") {
    let conflict = try captured("channels-conflict")
    checkEqual(conflict.status, 409)
    let decoded = conflict.decode(ChannelConflictResponse.self)
    check(decoded?.conflicts != nil, "conflicts decode")
    if let c = decoded?.conflicts {
        checkEqual(c.routes.count, 29, "33..64 minus the 3 cleared")
        checkEqual(c.sendOutputs.count, 1)
        checkEqual(c.sendOutputs.first?.outputs.count, 16)
        checkEqual(MenuModel.conflictText(c), "29 routes and 16 send channels use channels that would no longer exist.")
    }
    check(decoded?.error.isEmpty == false, "engine error text present")

    let restart = try captured("device-restart")
    checkEqual(restart.status, 200)
    let s = try capturedStatus("status-restart-pending")
    checkEqual(s.restartPending, true)
    checkEqual(s.configuredCounts, ChannelCounts(outputs: 128, inputs: 32))
    checkEqual(s.channelsPlay, 64, "the running region keeps its counts until the restart")
    let p = StatusPresenter.present(.online(s, at: Date()))
    check(p.lines.contains("Device: 128 outputs, 32 inputs (restarting…)"), "restart line: \(p.lines)")
    checkEqual(MenuModel.checkedChannelPreset(s.configuredCounts), nil, "128 x 32 is custom")
    checkEqual(MenuModel.channelsMenuTitle(s.configuredCounts), "Device Channels (custom: 128 x 32)")
}

test("captures: custom receive buffer") {
    let device = try captured("device-custom-buffer")
    checkEqual(device.status, 200)
    let s = try capturedStatus("status-custom-buffer")
    checkEqual(s.rxLatencyMs, 7.5)
    checkEqual(s.latency?.inputFrames, 360)
    checkEqual(MenuModel.checkedBufferPreset(s.rxLatencyMs), nil)
    checkEqual(MenuModel.bufferMenuTitle(s.rxLatencyMs), "Receive Buffer (custom: 7.5 ms)")
    let p = StatusPresenter.present(.online(s, at: Date()))
    check(p.lines.contains("Receive buffer: 7.5 ms (apps see 8.5 ms in, 6.0 ms out)"), "buffer line: \(p.lines)")
}

test("captures: routing lock") {
    let on = try captured("lock-on")
    checkEqual(on.decode(LockState.self)?.locked, true)
    let refused = try captured("locked-apply")
    checkEqual(refused.status, 423)
    checkEqual(refused.errorMessage, "Routing is locked. Unlock it in Settings or from the EtherAudio menu.",
               "423 shown verbatim")
    let s = try capturedStatus("status-locked")
    checkEqual(s.routingLocked, true)
    check(StatusPresenter.present(.online(s, at: Date())).lines.contains(StatusPresenter.lockedLine), "lock line")
}

test("captures: following a leader that never answers delay requests") {
    // Captured by Tests/capture-clock-fixture.sh: a loopback engine
    // following tools/ptp-leader-sim with --resp none (the Dante case).
    let s = try capturedStatus("status-clock-warnings")
    if let v = workspaceVersion() {
        checkEqual(s.version, v, "captures are from the current workspace version (rerun capture-clock-fixture.sh)")
    }
    checkEqual(s.clock.role, "follower")
    checkEqual(s.clock.locked, true)
    checkEqual(s.clock.ptpEnabled, true)
    checkEqual(s.clock.warnings.count, 1)
    check(s.clock.warnings.first?.hasPrefix("Following the network clock leader, but no delay measurement yet.") == true,
          "warning: \(s.clock.warnings)")
    let p = StatusPresenter.present(.online(s, at: Date()))
    check(p.lines[1].hasPrefix("Clock: PTP locked · GM "), "clock line: \(p.lines)")
    checkEqual(p.lines[2], "Clock warning: Following the network clock leader, but no delay measurement yet.")
    checkEqual(p.lines.filter { $0.hasPrefix("Clock warning:") }.count, 1)
    checkEqual(p.health, .ok)

    // The other captures come from an engine started with --no-ptp
    // (capture-fixtures.sh): their one clock warning says so, with its
    // reason, and the clock line reads PTP off.
    for name in ["status-default", "status-routes", "status-locked", "status-custom-buffer",
                 "status-restart-pending"] {
        let other = try capturedStatus(name)
        checkEqual(other.clock.ptpEnabled, false, name)
        checkEqual(StatusPresenter.clockWarningLines(other.clock),
                   ["Clock warning: PTP is off: it was turned off when EtherAudio started (--no-ptp)."], name)
        let lines = StatusPresenter.present(.online(other, at: Date())).lines
        check(lines.contains { $0.contains("PTP off (this Mac's own clock)") }, "\(name) clock line: \(lines)")
    }
}

test("captures: a receive stream that stopped (network check warning)") {
    // Captured by Tests/capture-network-fixture.sh: a loopback engine
    // receiving a source added by SDP that stops after 2 s.
    let s = try capturedStatus("status-network-warnings")
    if let v = workspaceVersion() {
        checkEqual(s.version, v, "captures are from the current workspace version (rerun capture-network-fixture.sh)")
    }
    let n = s.networkCheck
    checkEqual(n?.state, "checked")
    checkEqual(n?.worst, "warn")
    checkEqual(n?.qos, "aes67")
    checkEqual(n?.querier, "off", "loopback")
    checkEqual(n?.refresh, "loopback")
    checkEqual(n?.warnings.count, 1)
    check(n?.warnings.first?.hasPrefix("Audio from \"Desk\" stopped") == true, "warning: \(String(describing: n))")
    let lines = StatusPresenter.present(.online(s, at: Date())).lines
    let w = lines.filter { $0.hasPrefix("Network warning: ") }
    checkEqual(w.count, 1, "\(lines)")
    check(w.first?.hasPrefix("Network warning: Audio from \"Desk\" stopped") == true, "\(w)")
    checkEqual(w.first, n?.warnings.first.flatMap(StatusPresenter.shortWarning).map { "Network warning: " + $0 })

    // The other captures: checked, nothing to warn about on loopback.
    for name in ["status-default", "status-routes", "status-locked", "status-custom-buffer",
                 "status-restart-pending", "status-clock-warnings"] {
        let other = try capturedStatus(name)
        checkEqual(other.networkCheck?.warnings ?? ["missing"], [], name)
        checkEqual(StatusPresenter.networkWarningLines(other.networkCheck), [], name)
    }
}

test("captures: no em dash in any engine text the app shows") {
    let names = try FileManager.default.contentsOfDirectory(atPath: fixturesDir.path).filter { $0.hasSuffix(".json") }
    check(names.count >= 15, "fixtures present in \(fixturesDir.path)")
    for n in names {
        let text = try String(contentsOf: fixturesDir.appendingPathComponent(n), encoding: .utf8)
        check(!text.contains("\u{2014}"), "em dash in \(n)")
    }
}

// MARK: - Routing window web view (UI-8)

/// Code lines of an app source file (comment lines and trailing `//`
/// comments removed), for checks on files that need AppKit/WebKit and so
/// cannot be compiled into these tests on Linux.
func appSourceCode(_ name: String) throws -> String {
    let url = fixturesDir.deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("Sources", isDirectory: true).appendingPathComponent(name)
    let text = try String(contentsOf: url, encoding: .utf8)
    return text.split(separator: "\n", omittingEmptySubsequences: false).map { raw -> String in
        var line = String(raw)
        if let r = line.range(of: "//") { line = String(line[..<r.lowerBound]) }
        return line
    }.joined(separator: "\n")
}

test("routing window keeps the collapse map (localStorage) across app restarts") {
    // SPEC 12.2: the page stores collapsed devices in localStorage
    // ("ea.collapsed"). A non-persistent WKWebsiteDataStore keeps that in
    // memory only, so every quit, logout or reboot lost the volunteers'
    // choices. Freshness after an upgrade comes from the engine's no-store
    // headers and the request cache policy, not from a throwaway store.
    let code = try appSourceCode("RoutingWindowController.swift")
    check(!code.contains("nonPersistent"), "routing window must not use a non-persistent data store")
    check(code.contains("websiteDataStore = WKWebsiteDataStore.default()"),
          "routing window uses the persistent default data store")
    check(code.contains(".reloadIgnoringLocalCacheData"),
          "loadHome still bypasses the local cache (fresh UI after an upgrade)")
}

test("legacy migration: runs at launch before user defaults are read") {
    let code = try appSourceCode("AppDelegate.swift")
    guard let migrate = code.range(of: "LegacyMigration.runAtLaunch("),
          let login = code.range(of: "LoginItemController.applyLaunchPolicy()"),
          let status = code.range(of: "buildStatusItem()\n") else {
        check(false, "runAtLaunch, applyLaunchPolicy or buildStatusItem missing in AppDelegate.swift")
        return
    }
    check(migrate.lowerBound < login.lowerBound, "migration before the login item policy")
    check(migrate.lowerBound < status.lowerBound, "migration before the status item")
    let guardCall = code.range(of: "SingleInstanceGuard.handOverToRunningCopy(")
    check(guardCall != nil && guardCall!.lowerBound < migrate.lowerBound,
          "a copy that hands over and quits does not migrate")
}

// MARK: - Summary

print("\(checks) checks, \(failures) failures")
exit(failures == 0 ? 0 : 1)
