// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Helpers that open other apps and files (Audio MIDI Setup, the engine log,
// the web UI in the default browser), restart Core Audio, show the About
// panel, and the alerts the menu actions use. All functions run on the main
// actor (menu actions). Opening apps returns immediately (NSWorkspace
// launches them asynchronously); alerts and the Core Audio restart are
// modal.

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

    /// Restarts coreaudiod with an administrator prompt (SPEC 10): runs
    /// `killall coreaudiod` through NSAppleScript's `do shell script ... with
    /// administrator privileges`. launchd starts coreaudiod again at once.
    /// A cancelled password prompt or another failure is shown in an alert.
    static func restartCoreAudio() {
        guard let script = NSAppleScript(source: MenuModel.restartCoreAudioScript) else {
            showError(title: "Could not restart Core Audio",
                      message: MenuModel.restartCoreAudioFailure(errorNumber: nil, message: nil))
            return
        }
        var errorInfo: NSDictionary?
        _ = script.executeAndReturnError(&errorInfo)
        if let info = errorInfo {
            let number = (info[NSAppleScript.errorNumber] as? NSNumber)?.intValue
            let message = info[NSAppleScript.errorMessage] as? String
            showError(title: "Could not restart Core Audio",
                      message: MenuModel.restartCoreAudioFailure(errorNumber: number, message: message))
        }
    }

    /// The standard About panel with the app icon: "EtherAudio 0.0.2...",
    /// the copyright line, MPL-2.0 (SPEC 10).
    static func showAbout(version: String) {
        NSApp.activate()
        let credits = NSAttributedString(
            string: "Copyright © 2026 Friday Night Light Ministries, Inc.\nFree and open source under the Mozilla Public License 2.0 (MPL-2.0).",
            attributes: [.font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
                         .foregroundColor: NSColor.labelColor])
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: "EtherAudio",
            .applicationVersion: version,
            .version: "",
            .credits: credits,
        ])
    }

    /// Shows a modal informational alert. The app is an accessory (menu bar)
    /// app, so it activates itself first to bring the alert to the front.
    static func showError(title: String, message: String) {
        NSApp.activate()
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        _ = alert.runModal()
    }
}

/// Modal alerts for the menu actions. The app is an accessory (menu bar)
/// app, so each activates it first to bring the alert to the front.
@MainActor
enum Alerts {
    /// Asks a question with [button] and [Cancel]; true for [button].
    static func confirm(_ message: String, _ informative: String, button: String) -> Bool {
        NSApp.activate()
        let alert = NSAlert()
        alert.messageText = message
        alert.informativeText = informative
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn
    }

    /// Shows an error from the engine verbatim (423 included).
    static func error(_ title: String, _ message: String?) {
        SystemActions.showError(title: title,
                                message: message ?? "Something went wrong. Please try again.")
    }

    /// Asks for one line of text; nil when cancelled.
    static func askText(_ message: String, _ informative: String, button: String) -> String? {
        NSApp.activate()
        let alert = NSAlert()
        alert.messageText = message
        alert.informativeText = informative
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: "Cancel")
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        field.placeholderString = "Sunday"
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        guard alert.runModal() == .alertFirstButtonReturn else { return nil }
        return field.stringValue
    }
}
