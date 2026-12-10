// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// "Open at Login" decisions for the menu bar app. Pure Foundation code with
// no ServiceManagement dependency, so it is unit tested on any platform (see
// Tests/main.swift). LoginItemController.swift applies these decisions with
// SMAppService.mainApp (macOS 13+).
//
// Behaviour:
// - On the first launch of the installed copy (/Applications/EtherAudio.app)
//   the app registers itself as a login item, so the status icon comes back
//   after a reboot. A flag in user defaults records that this default was
//   applied; later launches never register again, so a user who turns it
//   off (in the menu or in System Settings) stays opted out.
// - Copies run from anywhere else (a build directory) never register
//   automatically.
// - The "Open at Login" menu item toggles registration. When macOS needs the
//   user's approval, the item opens System Settings → Login Items instead.

import Foundation

/// Mirror of `SMAppService.Status`.
enum LoginItemStatus: Equatable {
    case notRegistered
    case enabled
    case requiresApproval
    case notFound
}

enum LoginItemPolicy {
    /// User defaults key: true once the first-launch default was applied.
    static let defaultAppliedKey = "LoginItemDefaultApplied"
    /// Where the installer puts the app (SPEC section 11).
    static let installedAppPath = "/Applications/EtherAudio.app"
    /// Menu item title.
    static let menuTitle = "Open at Login"

    enum FirstLaunchAction: Equatable {
        /// Nothing to do (already applied, or not the installed copy).
        case none
        /// Register the login item, then record the default as applied.
        case register
        /// Already registered (e.g. a reinstall): only record the flag.
        case markApplied
    }

    enum ToggleAction: Equatable {
        case register
        case unregister
        /// Registered but disabled or waiting for approval: only the user
        /// can change that, in System Settings → General → Login Items.
        case openSystemSettings
    }

    enum MenuState: Equatable {
        case on
        case off
        /// Registered, but macOS waits for the user's approval.
        case mixed
    }

    /// True when `bundlePath` is the installed app, ignoring a trailing
    /// slash and "." / ".." components.
    static func isInstalledCopy(_ bundlePath: String) -> Bool {
        guard !bundlePath.isEmpty else { return false }
        let standardized = URL(fileURLWithPath: bundlePath).standardizedFileURL.path
        return standardized == installedAppPath
    }

    static func firstLaunchAction(defaultApplied: Bool,
                                  status: LoginItemStatus,
                                  bundlePath: String) -> FirstLaunchAction {
        if defaultApplied || !isInstalledCopy(bundlePath) { return .none }
        switch status {
        case .notRegistered, .notFound: return .register
        case .enabled, .requiresApproval: return .markApplied
        }
    }

    /// Whether a registration attempt counts as having applied the default.
    /// A failed attempt (status still not registered) is retried on the next
    /// launch.
    static func registrationApplied(statusAfter: LoginItemStatus) -> Bool {
        statusAfter == .enabled || statusAfter == .requiresApproval
    }

    static func toggleAction(for status: LoginItemStatus) -> ToggleAction {
        switch status {
        case .enabled: return .unregister
        case .requiresApproval: return .openSystemSettings
        case .notRegistered, .notFound: return .register
        }
    }

    /// After a register() from the menu, open System Settings if macOS still
    /// needs the user's approval.
    static func shouldOpenSystemSettings(afterRegister status: LoginItemStatus) -> Bool {
        status == .requiresApproval
    }

    static func menuState(for status: LoginItemStatus) -> MenuState {
        switch status {
        case .enabled: return .on
        case .requiresApproval: return .mixed
        case .notRegistered, .notFound: return .off
        }
    }

    static func menuToolTip(for status: LoginItemStatus) -> String {
        switch status {
        case .enabled:
            return "EtherAudio opens automatically when you log in."
        case .requiresApproval:
            return "Allow EtherAudio in System Settings → General → Login Items."
        case .notRegistered, .notFound:
            return "EtherAudio does not open at login."
        }
    }
}
