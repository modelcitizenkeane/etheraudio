// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Helpers that open other apps and files: Audio MIDI Setup, the engine log,
// and the web UI in the default browser. All functions run on the main actor
// (menu actions) and return immediately: NSWorkspace launches apps
// asynchronously.

import AppKit

@MainActor
enum SystemActions {
    /// Engine log written by launchd (SPEC section 2).
    static let logFileURL = URL(fileURLWithPath: "/Library/Logs/EtherAudio/etheraudiod.log")

    static let audioMIDISetupBundleID = "com.apple.audio.AudioMIDISetup"
    static let audioMIDISetupFallbackPath = "/System/Applications/Utilities/Audio MIDI Setup.app"
    static let consoleBundleID = "com.apple.Console"

    /// Opens Audio MIDI Setup so the user can select the EtherAudio device or
    /// configure aggregate devices.
    static func openAudioMIDISetup() {
        let workspace = NSWorkspace.shared
        var appURL = workspace.urlForApplication(withBundleIdentifier: audioMIDISetupBundleID)
        if appURL == nil, FileManager.default.fileExists(atPath: audioMIDISetupFallbackPath) {
            appURL = URL(fileURLWithPath: audioMIDISetupFallbackPath)
        }
        guard let url = appURL else {
            showError(title: "Audio MIDI Setup not found",
                      message: "Open it from /System/Applications/Utilities.")
            return
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        workspace.openApplication(at: url, configuration: configuration) { _, error in
            if let error = error {
                let message = error.localizedDescription
                // The completion handler runs on a background queue.
                Task { @MainActor in
                    showError(title: "Could not open Audio MIDI Setup", message: message)
                }
            }
        }
    }

    /// Opens the engine log in Console (falls back to the default app for
    /// .log files). If the log does not exist yet, explains why.
    static func openLogFile() {
        let path = logFileURL.path
        guard FileManager.default.fileExists(atPath: path) else {
            showError(title: "No engine log yet",
                      message: "\(path) does not exist. It is created when the EtherAudio engine "
                        + "(etheraudiod) is started by launchd. Reinstall EtherAudio if the engine never starts.")
            return
        }
        let workspace = NSWorkspace.shared
        if let consoleURL = workspace.urlForApplication(withBundleIdentifier: consoleBundleID) {
            let configuration = NSWorkspace.OpenConfiguration()
            configuration.activates = true
            workspace.open([logFileURL], withApplicationAt: consoleURL,
                           configuration: configuration) { _, error in
                if error != nil {
                    // Console refused; try the default handler instead.
                    Task { @MainActor in _ = NSWorkspace.shared.open(logFileURL) }
                }
            }
        } else if !workspace.open(logFileURL) {
            workspace.activateFileViewerSelecting([logFileURL])
        }
    }

    /// Opens a URL (the web routing UI) in the user's default browser.
    static func openInBrowser(_ url: URL) {
        if !NSWorkspace.shared.open(url) {
            showError(title: "Could not open browser", message: url.absoluteString)
        }
    }

    /// Shows a modal informational alert. The app is an accessory (menu bar)
    /// app, so it activates itself first to bring the alert to the front.
    static func showError(title: String, message: String) {
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        _ = alert.runModal()
    }
}
