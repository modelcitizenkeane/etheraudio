// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// "Open at Login" decisions for the menu bar app. Pure Foundation code with
// no ServiceManagement dependency, so it is unit tested on any platform (see
// Tests/main.swift). LoginItemController.swift applies these decisions with
// SMAppService.mainApp (macOS 13+).
//
// Behaviour:
// - Only the installed copy (/Applications/EtherAudio.app) ever registers.
//   SMAppService.mainApp registers the bundle that is running, so a copy in
//   a build folder that registered would make macOS start that copy at
//   login. Copies run from anywhere else never register, and their
//   "Open at Login" menu item is disabled and says why.
// - On the first launch of the installed copy the app registers itself as a
//   login item, so the status icon comes back after a reboot. A flag in
//   user defaults records that this default was applied; later launches
//   never register again, so a user who turns it off (in the menu or in
//   System Settings) stays opted out.
// - Every registration records the registering bundle's path in user
//   defaults. When the installed copy launches and finds the login item on
//   but registered by another copy (or by a build before 0.0.2, which
//   recorded no path), it registers again from /Applications, once.
// - The "Open at Login" menu item toggles registration. When macOS needs the
//   user's approval, the item opens System Settings > Login Items instead.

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
    /// User defaults key: bundle path of the copy that last registered the
    /// login item (0.0.2 and later; absent before).
    static let registeredPathKey = "LoginItemRegisteredPath"
    /// Where the installer puts the app (SPEC section 11).
    static let installedAppPath = "/Applications/EtherAudio.app"
    /// Menu item title.
    static let menuTitle = "Open at Login"
    /// Menu item title in a copy outside /Applications (item disabled).
    static let notInstalledMenuTitle = "Open at Login (only from /Applications/EtherAudio.app)"

    enum LaunchAction: Equatable {
        /// Nothing to do (already applied, or not the installed copy).
        case none
        /// Register the login item, then record the default as applied.
        case register
        /// Already registered by this copy (e.g. a reinstall): only record
        /// the flag.
        case markApplied
        /// Registered, but by another copy or by a build that did not
        /// record its path: unregister, then register from this copy.
        case reregister
    }

    enum ToggleAction: Equatable {
        case register
        case unregister
        /// Registered but disabled or waiting for approval: only the user
        /// can change that, in System Settings > General > Login Items.
        case openSystemSettings
        /// This copy is not in /Applications: never register it.
        case none
    }

    enum MenuState: Equatable {
        case on
        case off
        /// Registered, but macOS waits for the user's approval.
        case mixed
    }

    /// Everything the "Open at Login" menu item shows.
    struct MenuItem: Equatable {
        var title: String
        var isEnabled: Bool
        var state: MenuState
        var toolTip: String
    }

    /// True when `bundlePath` is the installed app, ignoring a trailing
    /// slash and "." / ".." components.
    static func isInstalledCopy(_ bundlePath: String) -> Bool {
        guard !bundlePath.isEmpty else { return false }
        let standardized = URL(fileURLWithPath: bundlePath).standardizedFileURL.path
        return standardized == installedAppPath
    }

    /// What to do at launch. `registeredPath` is the value stored under
    /// `registeredPathKey` (nil when absent).
    static func launchAction(defaultApplied: Bool,
                             status: LoginItemStatus,
                             bundlePath: String,
                             registeredPath: String?) -> LaunchAction {
        guard isInstalledCopy(bundlePath) else { return .none }
        switch status {
        case .enabled:
            // On, but possibly pointing at a build folder copy: move it to
            // this copy. Also runs when the user turned it on in an earlier
            // build, which is what they want.
            if !isInstalledCopy(registeredPath ?? "") { return .reregister }
            return defaultApplied ? .none : .markApplied
        case .requiresApproval:
            // Waiting for the user in System Settings; registering again
            // would not change that.
            return defaultApplied ? .none : .markApplied
        case .notRegistered, .notFound:
            return defaultApplied ? .none : .register
        }
    }

    /// Whether a registration attempt counts as having applied the default.
    /// A failed attempt (status still not registered) is retried on the next
    /// launch.
    static func registrationApplied(statusAfter: LoginItemStatus) -> Bool {
        statusAfter == .enabled || statusAfter == .requiresApproval
    }

    static func toggleAction(for status: LoginItemStatus, bundlePath: String) -> ToggleAction {
        guard isInstalledCopy(bundlePath) else { return .none }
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
            return "Allow EtherAudio in System Settings > General > Login Items."
        case .notRegistered, .notFound:
            return "EtherAudio does not open at login."
        }
    }

    /// The menu item for `status` in the copy at `bundlePath`.
    static func menuItem(status: LoginItemStatus, bundlePath: String) -> MenuItem {
        guard isInstalledCopy(bundlePath) else {
            let shown = bundlePath.isEmpty ? "outside /Applications" : "from \(bundlePath)"
            return MenuItem(
                title: notInstalledMenuTitle,
                isEnabled: false,
                state: .off,
                toolTip: "This copy of EtherAudio runs \(shown). Only \(installedAppPath) "
                    + "can open at login, so that a copy in a build folder never starts instead of it. "
                    + "Install EtherAudio, then open it from the Applications folder.")
        }
        return MenuItem(title: menuTitle, isEnabled: true,
                        state: menuState(for: status), toolTip: menuToolTip(for: status))
    }
}
