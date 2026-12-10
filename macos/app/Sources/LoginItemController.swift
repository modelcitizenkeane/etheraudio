// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Registers the app as a login item with SMAppService.mainApp (macOS 13+,
// ServiceManagement), following the decisions in LoginItemPolicy.swift.
// Main actor only; all calls are quick and run from launch or a menu action.
//
// The registration is per user. uninstall.sh runs as root and cannot remove
// it, but once /Applications/EtherAudio.app is deleted the login item has
// nothing to launch and does nothing.

import AppKit
import ServiceManagement

@MainActor
enum LoginItemController {
    static var status: LoginItemStatus {
        map(SMAppService.mainApp.status)
    }

    static func map(_ status: SMAppService.Status) -> LoginItemStatus {
        switch status {
        case .notRegistered: return .notRegistered
        case .enabled: return .enabled
        case .requiresApproval: return .requiresApproval
        case .notFound: return .notFound
        @unknown default: return .notFound
        }
    }

    /// Called once from applicationDidFinishLaunching.
    static func applyFirstLaunchDefault(defaults: UserDefaults = .standard) {
        let applied = defaults.bool(forKey: LoginItemPolicy.defaultAppliedKey)
        switch LoginItemPolicy.firstLaunchAction(defaultApplied: applied,
                                                 status: status,
                                                 bundlePath: Bundle.main.bundlePath) {
        case .none:
            return
        case .markApplied:
            defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
        case .register:
            do {
                try SMAppService.mainApp.register()
            } catch {
                NSLog("EtherAudio: could not register as login item: %@", error.localizedDescription)
            }
            if LoginItemPolicy.registrationApplied(statusAfter: status) {
                defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
            }
        }
    }

    /// Menu action: toggles "Open at Login".
    static func toggle(defaults: UserDefaults = .standard) {
        // Any explicit choice replaces the first-launch default.
        defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
        do {
            switch LoginItemPolicy.toggleAction(for: status) {
            case .register:
                try SMAppService.mainApp.register()
                if LoginItemPolicy.shouldOpenSystemSettings(afterRegister: status) {
                    SMAppService.openSystemSettingsLoginItems()
                }
            case .unregister:
                try SMAppService.mainApp.unregister()
            case .openSystemSettings:
                SMAppService.openSystemSettingsLoginItems()
            }
        } catch {
            SystemActions.showError(title: "Could not change Open at Login",
                                    message: error.localizedDescription)
        }
    }

    /// Updates the menu item's check mark and tooltip from the current status.
    static func update(_ item: NSMenuItem) {
        let current = status
        switch LoginItemPolicy.menuState(for: current) {
        case .on: item.state = .on
        case .off: item.state = .off
        case .mixed: item.state = .mixed
        }
        item.toolTip = LoginItemPolicy.menuToolTip(for: current)
    }
}
