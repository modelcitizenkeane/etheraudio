// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Pure Foundation logic behind the control menus of the menu bar app
// (docs/SPEC.md section 10): the Device Channels and Receive Buffer presets
// and their check marks, the texts of the confirmation alerts, the routing
// window links and the "device not in sync for 15 s" watch. No AppKit, so
// it is unit tested on Linux (Tests/main.swift).

import Foundation

/// One entry of the "Device Channels" submenu.
struct ChannelPreset: Equatable {
    var outputs: Int
    var inputs: Int
    var isDefault: Bool

    /// "2 x 2", "64 x 64 (default)".
    var title: String {
        "\(outputs) x \(inputs)" + (isDefault ? " (default)" : "")
    }
}

enum MenuModel {
    // MARK: - Device channels

    /// Smallest and largest count per direction (SPEC 3, `EA_MIN_CHANNELS`,
    /// `EA_MAX_CHANNELS`).
    static let channelsMin = 1
    static let channelsMax = 256

    /// The presets of the "Device Channels" submenu, in menu order.
    static let channelPresets: [ChannelPreset] = [
        ChannelPreset(outputs: 2, inputs: 2, isDefault: false),
        ChannelPreset(outputs: 8, inputs: 8, isDefault: false),
        ChannelPreset(outputs: 16, inputs: 16, isDefault: false),
        ChannelPreset(outputs: 32, inputs: 32, isDefault: false),
        ChannelPreset(outputs: 64, inputs: 64, isDefault: true),
        ChannelPreset(outputs: 128, inputs: 128, isDefault: false),
        ChannelPreset(outputs: 256, inputs: 256, isDefault: false),
    ]

    /// Index of the preset that matches the configured counts (the one with
    /// the check mark), or nil (custom counts such as 128 x 32).
    static func checkedChannelPreset(_ counts: ChannelCounts?) -> Int? {
        guard let c = counts else { return nil }
        return channelPresets.firstIndex { $0.outputs == c.outputs && $0.inputs == c.inputs }
    }

    /// Title of the "Device Channels" submenu item.
    static func channelsMenuTitle(_ counts: ChannelCounts?) -> String {
        guard let c = counts, c.outputs > 0, c.inputs > 0,
              checkedChannelPreset(c) == nil else {
            return "Device Channels"
        }
        return "Device Channels (custom: \(c.outputs) x \(c.inputs))"
    }

    /// Confirmation before a channel-count change: (message, informative
    /// text) of the alert (SPEC 10).
    static func channelChangeQuestion(outputs: Int, inputs: Int) -> (String, String) {
        ("Change EtherAudio to " + StatusPresenter.plural(outputs, "output") + " and "
            + StatusPresenter.plural(inputs, "input") + "?",
         "EtherAudio restarts and the audio device changes size. Audio stops for a few seconds. "
            + "Apps using EtherAudio may need to be restarted.")
    }

    /// The second alert after a 409: "12 routes and 2 send channels use
    /// channels that would no longer exist." (SPEC 10). Counts every
    /// conflicting route, every send output and every channel name.
    static func conflictText(_ c: ChannelConflicts) -> String {
        let routes = c.routes.count
        let sendChannels = c.sendOutputs.reduce(0) { $0 + $1.outputs.count }
        let names = c.names.outputs + c.names.inputs
        var parts: [String] = []
        if routes > 0 { parts.append(StatusPresenter.plural(routes, "route")) }
        if sendChannels > 0 { parts.append(StatusPresenter.plural(sendChannels, "send channel")) }
        if names > 0 { parts.append(StatusPresenter.plural(names, "channel name")) }
        if parts.isEmpty {
            return "Some routes and sends use channels that would no longer exist."
        }
        let total = routes + sendChannels + names
        let verb = total == 1 ? "uses" : "use"
        return joinedList(parts) + " \(verb) channels that would no longer exist."
    }

    // MARK: - Receive buffer

    /// Presets of the "Receive Buffer" submenu in ms (SPEC 3.4, 10).
    static let bufferPresets: [Double] = [3, 5, 10, 20, 50]
    static let defaultBufferMs: Double = 5
    /// The one-line trade-off shown as a disabled item.
    static let bufferNote = "Larger survives a busier network; smaller cuts delay."

    /// "3 ms", "5 ms (default)".
    static func bufferTitle(_ ms: Double) -> String {
        StatusPresenter.formatMs(ms) + " ms" + (ms == defaultBufferMs ? " (default)" : "")
    }

    /// Index of the preset equal to the current receive buffer, or nil when
    /// it is a custom value (or unknown).
    static func checkedBufferPreset(_ ms: Double?) -> Int? {
        guard let v = ms, v.isFinite else { return nil }
        return bufferPresets.firstIndex { abs($0 - v) < 1e-6 }
    }

    /// "Receive Buffer", or "Receive Buffer (custom: 7.5 ms)" when the value
    /// matches no preset.
    static func bufferMenuTitle(_ ms: Double?) -> String {
        guard let v = ms, v.isFinite, checkedBufferPreset(v) == nil else {
            return "Receive Buffer"
        }
        return "Receive Buffer (custom: " + StatusPresenter.formatMs(v) + " ms)"
    }

    // MARK: - Presets

    /// The question before a preset is loaded, from the dry-run result:
    /// "Load preset Sunday? 12 routes change, 3 are removed, 2 sources are
    /// missing." (SPEC 10). "Change" counts added and replaced routes;
    /// missing sources are counted once each.
    static func presetLoadQuestion(name: String, result: PresetApplyResult) -> String {
        let changed = result.added + result.replaced
        let removed = result.removed
        let missingSources = Set(result.missing.map { $0.source }).count
        var parts: [String] = []
        if changed > 0 {
            parts.append(changed == 1 ? "1 route changes" : "\(changed) routes change")
        }
        if removed > 0 {
            if parts.isEmpty {
                parts.append(removed == 1 ? "1 route is removed" : "\(removed) routes are removed")
            } else {
                parts.append(removed == 1 ? "1 is removed" : "\(removed) are removed")
            }
        }
        if missingSources > 0 {
            parts.append(missingSources == 1 ? "1 source is missing"
                         : "\(missingSources) sources are missing")
        }
        let question = "Load preset \(name)?"
        if parts.isEmpty {
            return question + " The routing already matches it."
        }
        return question + " " + joinedList(parts, conjunction: ",") + "."
    }

    /// The question after a 409 on "Save Current Routing as Preset…".
    static func presetReplaceQuestion(name: String) -> String {
        "Replace preset \(name)?"
    }

    /// A preset name typed by the user, trimmed; nil when empty or when it
    /// cannot be used in a URL path (SPEC 7.8: no `/`).
    static func cleanPresetName(_ raw: String) -> String? {
        let name = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if name.isEmpty || name.contains("/") { return nil }
        return name
    }

    // MARK: - Restart Core Audio

    static let restartCoreAudioQuestion = "Restart Core Audio?"
    static let restartCoreAudioExplanation =
        "This restarts the macOS audio system. All apps lose audio for a few seconds. "
        + "You will be asked for an administrator password."
    /// Run through NSAppleScript (SPEC 10). `killall` rather than
    /// `launchctl kickstart`, which macOS blocks for coreaudiod since 14.4.
    static let restartCoreAudioScript =
        "do shell script \"/usr/bin/killall coreaudiod\" with administrator privileges"
    /// AppleScript error number of a cancelled password prompt.
    static let appleScriptUserCancelled = -128

    /// The alert text after the script failed.
    static func restartCoreAudioFailure(errorNumber: Int?, message: String?) -> String {
        if errorNumber == appleScriptUserCancelled {
            return "The password prompt was cancelled, so Core Audio was not restarted."
        }
        let detail = (message ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if detail.isEmpty {
            return "Core Audio could not be restarted."
        }
        return "Core Audio could not be restarted: " + detail
    }

    // MARK: - Routing window links

    /// Tabs of the web UI (SPEC 12.1).
    enum Tab: String {
        case receive, send, presets, settings, status
    }

    /// The web UI address with a tab fragment:
    /// "http://127.0.0.1:47800/#receive".
    static func routingURL(base: URL, tab: Tab) -> URL {
        var components = URLComponents(url: base, resolvingAgainstBaseURL: true)
            ?? URLComponents()
        if components.path.isEmpty { components.path = "/" }
        components.fragment = tab.rawValue
        return components.url ?? base
    }

    // MARK: - Helpers

    /// "a", "a and b", "a, b and c" (or with `conjunction: ","`:
    /// "a, b, c").
    static func joinedList(_ parts: [String], conjunction: String = "and") -> String {
        switch parts.count {
        case 0: return ""
        case 1: return parts[0]
        default:
            if conjunction == "," { return parts.joined(separator: ", ") }
            return parts.dropLast().joined(separator: ", ") + " \(conjunction) " + parts[parts.count - 1]
        }
    }
}

/// Watches whether the Core Audio device has been out of step with the
/// engine (counts or latencies, `driver.in_sync` false while the driver is
/// connected) for `threshold` seconds (SPEC 3.3, 10). Only then does the
/// menu show "Audio device has not picked up the change".
struct DeviceSyncWatch: Equatable {
    static let threshold: TimeInterval = 15

    /// Start of the current out-of-step period; nil while in step.
    private(set) var outOfSyncSince: Date?

    init() {}

    /// Folds in a poll result; returns true when the warning should show.
    mutating func update(_ connection: EngineConnection, now: Date) -> Bool {
        guard case .online(let status, _) = connection,
              status.driver.connected, status.driver.inSync == false else {
            outOfSyncSince = nil
            return false
        }
        let since = outOfSyncSince ?? now
        outOfSyncSince = since
        return now.timeIntervalSince(since) >= Self.threshold
    }
}
