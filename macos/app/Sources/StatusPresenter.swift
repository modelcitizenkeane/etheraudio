// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Turns an `EngineConnection` into the text and icon shown in the status
// menu. Pure Foundation code with no AppKit dependency, so it is unit tested
// (see Tests/main.swift). Menu lines follow docs/SPEC.md section 10.

import Foundation

/// Everything the menu needs to render the current state.
struct StatusPresentation: Equatable {
    /// Overall health, drives the status item icon.
    enum Health: Equatable {
        /// Engine reachable and running.
        case ok
        /// Engine reachable but something needs attention: engine stopped,
        /// an `interface_error` (loopback fallback, configured interface
        /// missing), or a stream whose socket could not be created.
        /// The driver never makes the status degraded: "not loaded" is
        /// shown as text only (Core Audio loads the driver on its own
        /// schedule, and older drivers only sent a heartbeat during IO, so
        /// `driver.connected` alone must not raise a warning).
        case degraded
        /// Engine unreachable, or no answer yet.
        case unreachable
    }

    var health: Health
    /// SF Symbol name for the status item. For `okSymbol` the app shows
    /// the brand template image (`templateImageName`) when the bundle has
    /// it, and this symbol otherwise.
    var symbolName: String
    /// Short tooltip / accessibility description.
    var tooltip: String
    /// Status lines in display order (engine, clock, clock warnings,
    /// driver, network, network problem, network warnings, device, receive
    /// buffer, sending,
    /// routes, lock, identity conflict, device not in sync, stream errors).
    var lines: [String]
}

enum StatusPresenter {
    /// Normal icon: the brand guide's stand-in for the braid (SF Symbols,
    /// macOS 11+), used when the template image is missing.
    static let okSymbol = "infinity"
    /// Icon when the engine is unreachable or needs attention.
    static let warningSymbol = "exclamationmark.triangle"
    /// Brand template image in the app's Resources
    /// (`StatusIconTemplate.png` and `@2x`, SPEC 12.9).
    static let templateImageName = "StatusIconTemplate"

    /// Shown when the Core Audio device has not reached the engine's
    /// settings 15 s after the driver connected (SPEC 3.3, 10).
    static let notInSyncLine = "Audio device has not picked up the change"
    static let lockedLine = "Routing is locked"
    /// First menu line when nothing answers on the API port. The usual
    /// cause on a working install: etheraudiod was switched off under
    /// System Settings > General > Login Items > Allow in the Background,
    /// so launchd does not start it.
    static let engineNotRunningLine = "Engine not running (check Login Items > Allow in the Background)"
    static let nodeConflictLine = "Another Mac uses this Mac's EtherAudio identity. See Settings."

    /// - Parameter deviceNotInSync: true when `DeviceSyncWatch` says the
    ///   device has been out of step for at least 15 s.
    static func present(_ connection: EngineConnection, now: Date = Date(),
                        deviceNotInSync: Bool = false) -> StatusPresentation {
        switch connection {
        case .connecting:
            return StatusPresentation(
                health: .unreachable,
                symbolName: okSymbol,
                tooltip: "EtherAudio: connecting to engine…",
                lines: ["Engine: connecting…"])

        case .offline(let reason, let since):
            let downFor = max(0, now.timeIntervalSince(since))
            // Connection refused: the engine process is not running (the
            // reason would only repeat the first line). Other failures
            // (timeout, HTTP error, bad answer) mean it runs but does not
            // answer properly: show the reason.
            let notRunning = reason == StatusClient.notRunningMessage
            var lines = notRunning ? [engineNotRunningLine] : ["Engine: not reachable", reason]
            if downFor >= 10 {
                lines.append("Unreachable for \(formatDuration(downFor))")
            }
            return StatusPresentation(
                health: .unreachable,
                symbolName: warningSymbol,
                tooltip: notRunning ? "EtherAudio: engine not running" : "EtherAudio: engine not reachable",
                lines: lines)

        case .online(let status, _):
            return presentOnline(status, deviceNotInSync: deviceNotInSync)
        }
    }

    private static func presentOnline(_ s: EngineStatus, deviceNotInSync: Bool) -> StatusPresentation {
        var lines: [String] = []

        // Engine
        var engine = "Engine: \(engineStateText(s.engineState))"
        if !s.version.isEmpty { engine += " · v\(s.version)" }
        if s.engineState.isRunning && s.uptimeS > 0 {
            engine += " · up \(formatDuration(s.uptimeS))"
        }
        lines.append(engine)

        // Clock, then one short line per clock warning (shown as text, like
        // the identity conflict: the icon stays as it is).
        lines.append("Clock: \(clockText(s.clock))")
        lines.append(contentsOf: clockWarningLines(s.clock))

        // Driver
        lines.append("Driver: \(driverText(s.driver))")

        // Network
        if !s.interface.isEmpty || !s.ip.isEmpty {
            let parts = [s.interface, s.ip].filter { !$0.isEmpty }
            var line = "Network: " + parts.joined(separator: " · ")
            if s.interfaceWireless { line += " (Wi-Fi)" }
            lines.append(line)
        }
        let interfaceProblem = problemText(s.interfaceError)
        if let problem = interfaceProblem {
            lines.append("Network problem: " + problem)
        }
        // The network check's worst findings (text only, like the clock
        // warnings: the icon stays as it is).
        lines.append(contentsOf: networkWarningLines(s.networkCheck))

        // Device size and latency (0.0.2 engines)
        if let device = deviceText(s) {
            lines.append(device)
        }
        if let buffer = receiveBufferText(s) {
            lines.append(buffer)
        }

        // Sending and routes
        lines.append(sendingText(s.tx, bandwidth: s.txBandwidthMbps))
        if let routes = s.routes {
            if let text = routesText(routes) { lines.append(text) }
        } else {
            // 0.0.1 engine: receive streams instead of routes.
            lines.append(legacyReceiveText(s.rx))
        }

        if s.routingLocked {
            lines.append(lockedLine)
        }
        if s.nodeIdConflict != nil {
            lines.append(nodeConflictLine)
        }
        if deviceNotInSync {
            lines.append(notInSyncLine)
        }

        let errors = streamErrorLines(tx: s.tx, rx: s.rx)
        lines.append(contentsOf: errors)

        // The engine state, the interface warning and stream errors decide
        // between ok and degraded; the driver line is informational (see
        // Health.degraded).
        let health: StatusPresentation.Health
        if !s.engineState.isRunning || interfaceProblem != nil || !errors.isEmpty {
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
        // PTP could not start (clock ports busy) or was switched off.
        if c.ptpEnabled == false { return "PTP off (this Mac's own clock)" }
        switch c.role.lowercased() {
        case "leader":
            return "PTP leader (this Mac)"
        case "follower":
            if c.locked {
                // Locked on the leader's rate, but the leader has not answered
                // a delay request: behind it by the network delay (SPEC 6).
                var text = c.lockState == "locked_without_delay"
                    ? "PTP locked, no delay measurement" : "PTP locked"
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

    /// Most stream error lines shown; the rest are summarised in one line.
    static let maxStreamErrorLines = 3

    /// Longest error message shown in one menu line (characters).
    static let maxProblemLength = 160

    /// A non-empty engine error message as a single, bounded menu line, or
    /// nil.
    static func problemText(_ message: String?) -> String? {
        guard let m = message else { return nil }
        let line = m.split(whereSeparator: { $0.isNewline }).joined(separator: " ")
            .trimmingCharacters(in: .whitespaces)
        if line.isEmpty { return nil }
        if line.count <= maxProblemLength { return line }
        return String(line.prefix(maxProblemLength - 1)) + "…"
    }

    /// Warnings longer than this are cut to their first sentence.
    static let maxClockWarningLength = 80

    /// One short line per clock warning (SPEC 7.8 `clock.warnings`), e.g.
    /// "Clock warning: Another clock leader is on the network. Set Clock
    /// role to Automatic." A longer warning is cut to its first sentence
    /// ("Clock warning: PTP is off: UDP port 319 is in use by another
    /// program (Dante Virtual Soundcard?)."); the routing window's Settings
    /// page shows the whole text.
    static func clockWarningLines(_ c: ClockStatus) -> [String] {
        c.warnings.compactMap { w in shortWarning(w).map { "Clock warning: " + $0 } }
    }

    /// A warning on one line, cut to its first sentence when longer than
    /// `maxClockWarningLength`; nil when empty.
    static func shortWarning(_ w: String) -> String? {
        guard var text = problemText(w) else { return nil }
        if text.count > maxClockWarningLength, let end = text.range(of: ". ") {
            text = String(text[..<end.lowerBound]) + "."
        }
        return text
    }

    /// One short line per network check warning (SPEC 7.8
    /// `network_check.warnings`, at most 3), e.g. "Network warning: The
    /// network link runs at half duplex." Cut to the first sentence when
    /// longer than `maxClockWarningLength`, as the clock warnings are; the
    /// routing window's Status page shows the whole text and the fix.
    static func networkWarningLines(_ n: NetworkCheckStatus?) -> [String] {
        guard let n = n else { return [] }
        return n.warnings.prefix(3).compactMap { w in shortWarning(w).map { "Network warning: " + $0 } }
    }

    /// One line per stream that reports an `error` (SPEC section 7: its
    /// socket could not be created, so it is configured but not running).
    static func streamErrorLines(tx: [TxStreamStatus], rx: [RxStreamStatus]) -> [String] {
        let all = tx.compactMap { t in problemText(t.error).map { "Send stream \"\(t.name)\": \($0)" } }
            + rx.compactMap { r in problemText(r.error).map { "Receive stream \"\(r.name)\": \($0)" } }
        guard all.count > maxStreamErrorLines else { return all }
        let shown = maxStreamErrorLines - 1
        return Array(all.prefix(shown)) + ["\(all.count - shown) more streams failed to start"]
    }

    /// "Device: 64 outputs, 64 inputs", with "(restarting…)" while a
    /// channel-count change waits for the engine restart. Nil for 0.0.1
    /// engines, which have no channel setting.
    static func deviceText(_ s: EngineStatus) -> String? {
        guard s.channelsConfigured != nil || s.restartPending else { return nil }
        let counts = s.restartPending ? s.configuredCounts
            : ChannelCounts(outputs: s.channelsPlay, inputs: s.channelsRec)
        guard counts.outputs > 0, counts.inputs > 0 else { return nil }
        var text = "Device: " + countsText(counts)
        if s.restartPending { text += " (restarting…)" }
        return text
    }

    /// "64 outputs, 64 inputs", "1 output, 2 inputs".
    static func countsText(_ c: ChannelCounts) -> String {
        plural(c.outputs, "output") + ", " + plural(c.inputs, "input")
    }

    /// "Receive buffer: 5 ms (apps see 6.0 ms in, 6.0 ms out)"; nil for
    /// 0.0.1 engines.
    static func receiveBufferText(_ s: EngineStatus) -> String? {
        guard let ms = s.rxLatencyMs else { return nil }
        var text = "Receive buffer: \(formatMs(ms)) ms"
        if let l = s.latency {
            text += " (apps see " + formatOneDecimal(l.inputMs) + " ms in, "
                + formatOneDecimal(l.outputMs) + " ms out)"
        }
        return text
    }

    /// "Sending: 4 streams, about 38.6 Mbit/s", "Sending: 3 of 4 streams,
    /// ..." when some are off or failed, "Sending: nothing".
    static func sendingText(_ tx: [TxStreamStatus], bandwidth: Double?) -> String {
        if tx.isEmpty { return "Sending: nothing" }
        // A stream with an error is configured but not running.
        let sending = tx.filter { $0.enabled && problemText($0.error) == nil }.count
        var text = "Sending: "
        if sending == tx.count {
            text += plural(tx.count, "stream")
        } else {
            text += "\(sending) of " + plural(tx.count, "stream")
        }
        if let mbps = bandwidth, mbps > 0, sending > 0 {
            text += ", about " + formatOneDecimal(mbps) + " Mbit/s"
        }
        return text
    }

    /// "Routes: 22 receiving, 2 waiting for source"; nil without routes.
    /// The other states are listed only when nonzero (SPEC 10).
    static func routesText(_ r: RouteCounts) -> String? {
        guard r.total > 0 else { return nil }
        var parts = ["\(r.receiving) receiving"]
        if r.connecting > 0 { parts.append("\(r.connecting) connecting") }
        if r.outOfTime > 0 { parts.append("\(r.outOfTime) out of time") }
        if r.noAudio > 0 { parts.append("\(r.noAudio) no audio") }
        if r.waiting > 0 { parts.append("\(r.waiting) waiting for source") }
        if r.error > 0 { parts.append(plural(r.error, "error")) }
        return "Routes: " + parts.joined(separator: ", ")
    }

    /// 0.0.1 engines: "Receiving: 1 of 2 streams (1 silent)".
    static func legacyReceiveText(_ rx: [RxStreamStatus]) -> String {
        let enabled = rx.filter { $0.enabled }.count
        let receiving = rx.filter { $0.enabled && $0.receiving }.count
        var text = "Receiving: \(receiving) of " + plural(enabled, "stream")
        if enabled > 0 && receiving < enabled {
            text += " (\(enabled - receiving) silent)"
        }
        return text
    }

    /// "1 output", "2 outputs".
    static func plural(_ n: Int, _ word: String) -> String {
        n == 1 ? "1 \(word)" : "\(n) \(word)s"
    }

    /// Milliseconds without trailing zeros: 5 -> "5", 7.5 -> "7.5",
    /// 0.25 -> "0.25" (two decimals at most).
    static func formatMs(_ ms: Double) -> String {
        guard ms.isFinite else { return "-" }
        let hundredths = (ms * 100).rounded()
        if hundredths.truncatingRemainder(dividingBy: 100) == 0 {
            return String(Int(hundredths / 100))
        }
        var text = String(format: "%.2f", hundredths / 100)
        while text.hasSuffix("0") { text.removeLast() }
        return text
    }

    /// One decimal: 6 -> "6.0".
    static func formatOneDecimal(_ x: Double) -> String {
        guard x.isFinite else { return "-" }
        return String(format: "%.1f", x)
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
        guard ns.isFinite else { return "-" }
        let a = abs(ns)
        if a < 1_000 { return String(format: "%.0f ns", ns) }
        if a < 1_000_000 { return String(format: "%.1f µs", ns / 1_000) }
        return String(format: "%.2f ms", ns / 1_000_000)
    }

    private static func twoDigits(_ n: Int) -> String {
        n < 10 ? "0\(n)" : "\(n)"
    }
}
