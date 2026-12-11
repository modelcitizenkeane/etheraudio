// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Turns an `EngineConnection` into the text and icon shown in the status
// menu. Pure Foundation code with no AppKit dependency, so it is unit tested
// (see Tests/StatusTests.swift).

import Foundation

/// Everything the menu needs to render the current state.
struct StatusPresentation: Equatable {
    /// Overall health, drives the status item icon.
    enum Health: Equatable {
        /// Engine reachable and running.
        case ok
        /// Engine reachable but something needs attention (engine stopped).
        /// The driver never makes the status degraded: "not loaded" is
        /// shown as text only (Core Audio loads the driver on its own
        /// schedule, and older drivers only sent a heartbeat during IO, so
        /// `driver.connected` alone must not raise a warning).
        case degraded
        /// Engine unreachable, or no answer yet.
        case unreachable
    }

    var health: Health
    /// SF Symbol name for the status item.
    var symbolName: String
    /// Short tooltip / accessibility description.
    var tooltip: String
    /// Status lines in display order (engine, clock, driver, network, streams).
    var lines: [String]
}

enum StatusPresenter {
    /// Normal icon (SF Symbols, macOS 11+).
    static let okSymbol = "waveform"
    /// Icon when the engine is unreachable or needs attention.
    static let warningSymbol = "exclamationmark.triangle"

    static func present(_ connection: EngineConnection, now: Date = Date()) -> StatusPresentation {
        switch connection {
        case .connecting:
            return StatusPresentation(
                health: .unreachable,
                symbolName: okSymbol,
                tooltip: "EtherAudio: connecting to engine…",
                lines: ["Engine: connecting…"])

        case .offline(let reason, let since):
            let downFor = max(0, now.timeIntervalSince(since))
            var lines = ["Engine: not reachable", reason]
            if downFor >= 10 {
                lines.append("Unreachable for \(formatDuration(downFor))")
            }
            return StatusPresentation(
                health: .unreachable,
                symbolName: warningSymbol,
                tooltip: "EtherAudio: engine not reachable",
                lines: lines)

        case .online(let status, _):
            return presentOnline(status)
        }
    }

    private static func presentOnline(_ s: EngineStatus) -> StatusPresentation {
        var lines: [String] = []

        // Engine
        var engine = "Engine: \(engineStateText(s.engineState))"
        if !s.version.isEmpty { engine += " · v\(s.version)" }
        if s.engineState.isRunning && s.uptimeS > 0 {
            engine += " · up \(formatDuration(s.uptimeS))"
        }
        lines.append(engine)

        // Clock
        lines.append("Clock: \(clockText(s.clock))")

        // Driver
        lines.append("Driver: \(driverText(s.driver))")

        // Network
        if !s.interface.isEmpty || !s.ip.isEmpty {
            let parts = [s.interface, s.ip].filter { !$0.isEmpty }
            lines.append("Network: " + parts.joined(separator: " · "))
        }

        // Streams
        lines.append(streamsText(tx: s.tx, rx: s.rx))

        // Only the engine state decides between ok and degraded; the driver
        // line is informational (see Health.degraded).
        let health: StatusPresentation.Health
        if !s.engineState.isRunning {
            health = .degraded
        } else {
            health = .ok
        }
        let tooltip: String
        switch health {
        case .ok: tooltip = "EtherAudio: running"
        case .degraded: tooltip = "EtherAudio: needs attention"
        case .unreachable: tooltip = "EtherAudio: engine not reachable"
        }
        return StatusPresentation(
            health: health,
            symbolName: health == .ok ? okSymbol : warningSymbol,
            tooltip: tooltip,
            lines: lines)
    }

    static func engineStateText(_ state: EngineState) -> String {
        switch state {
        case .stopped: return "stopped"
        case .freeRun: return "running"
        case .ptpLocked: return "running"
        case .other(let s): return s
        }
    }

    static func clockText(_ c: ClockStatus) -> String {
        switch c.role.lowercased() {
        case "leader":
            return "PTP leader (this Mac)"
        case "follower":
            if c.locked {
                var text = "PTP locked"
                if let gm = c.gmIdentity, !gm.isEmpty { text += " · GM \(gm)" }
                if let off = c.offsetNs { text += " · offset \(formatNanoseconds(off))" }
                return text
            }
            return "PTP acquiring lock…"
        case "freerun", "free_run", "free-run":
            return "free-running (no PTP leader)"
        case "":
            return c.locked ? "PTP locked" : "unknown"
        default:
            return c.locked ? "\(c.role), locked" : c.role
        }
    }

    /// The driver refreshes its heartbeat at least every second while it
    /// has the engine's shared memory mapped, IO or not (SPEC section 3,
    /// offset 80), so `connected == false` means the driver is not loaded
    /// (or not connected to this engine).
    static func driverText(_ d: DriverStatus) -> String {
        if d.ioRunning { return "running" }
        if d.connected { return "idle" }
        return "not loaded"
    }

    static func streamsText(tx: [TxStreamStatus], rx: [RxStreamStatus]) -> String {
        let txEnabled = tx.filter { $0.enabled }.count
        let rxEnabled = rx.filter { $0.enabled }.count
        let rxReceiving = rx.filter { $0.enabled && $0.receiving }.count
        var text = "Streams: \(txEnabled) of \(tx.count) sending · \(rxEnabled) of \(rx.count) receiving"
        if rxEnabled > 0 && rxReceiving < rxEnabled {
            text += " (\(rxEnabled - rxReceiving) silent)"
        }
        return text
    }

    /// "45s", "12m 03s", "3h 07m", "2d 04h".
    static func formatDuration(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds > 0 else { return "0s" }
        let total = Int(seconds.rounded(.down))
        let d = total / 86_400
        let h = (total % 86_400) / 3_600
        let m = (total % 3_600) / 60
        let s = total % 60
        if d > 0 { return "\(d)d " + twoDigits(h) + "h" }
        if h > 0 { return "\(h)h " + twoDigits(m) + "m" }
        if m > 0 { return "\(m)m " + twoDigits(s) + "s" }
        return "\(s)s"
    }

    /// Formats a signed nanosecond offset with a sensible unit.
    static func formatNanoseconds(_ ns: Double) -> String {
        guard ns.isFinite else { return "–" }
        let a = abs(ns)
        if a < 1_000 { return String(format: "%.0f ns", ns) }
        if a < 1_000_000 { return String(format: "%.1f µs", ns / 1_000) }
        return String(format: "%.2f ms", ns / 1_000_000)
    }

    private static func twoDigits(_ n: Int) -> String {
        n < 10 ? "0\(n)" : "\(n)"
    }
}
