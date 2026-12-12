// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Registers the app as a login item with SMAppService.mainApp (macOS 13+,
// ServiceManagement), following the decisions in LoginItemPolicy.swift.
// SMAppService.mainApp always means the running bundle, which is why only
// /Applications/EtherAudio.app may call register().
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
    static func applyLaunchPolicy(defaults: UserDefaults = .standard,
                                  bundlePath: String = Bundle.main.bundlePath) {
        let applied = defaults.bool(forKey: LoginItemPolicy.defaultAppliedKey)
        let registeredPath = defaults.string(forKey: LoginItemPolicy.registeredPathKey)
        switch LoginItemPolicy.launchAction(defaultApplied: applied,
                                            status: status,
                                            bundlePath: bundlePath,
                                            registeredPath: registeredPath) {
        case .none:
            return
        case .markApplied:
            defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
        case .register:
            register(defaults: defaults, bundlePath: bundlePath)
            if LoginItemPolicy.registrationApplied(statusAfter: status) {
                defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
            }
        case .reregister:
            // The login item may point at another copy of the app (a build
            // folder). Unregister, then register this copy.
            NSLog("EtherAudio: login item was registered by %@; registering %@ instead",
                  registeredPath ?? "an earlier build", bundlePath)
            do {
                try SMAppService.mainApp.unregister()
            } catch {
                NSLog("EtherAudio: could not unregister the old login item: %@", error.localizedDescription)
            }
            register(defaults: defaults, bundlePath: bundlePath)
            // If registering failed, the user had it on: clear the flag so
            // the next launch registers again instead of leaving it off.
            defaults.set(LoginItemPolicy.registrationApplied(statusAfter: status),
                         forKey: LoginItemPolicy.defaultAppliedKey)
        }
    }

    /// Registers this copy and records its path when that worked. Logs
    /// errors (launch-time use; the menu shows its own alert).
    private static func register(defaults: UserDefaults, bundlePath: String) {
        do {
            try SMAppService.mainApp.register()
        } catch {
            NSLog("EtherAudio: could not register as login item: %@", error.localizedDescription)
        }
        if LoginItemPolicy.registrationApplied(statusAfter: status) {
            defaults.set(bundlePath, forKey: LoginItemPolicy.registeredPathKey)
        }
    }

    /// Menu action: toggles "Open at Login".
    static func toggle(defaults: UserDefaults = .standard,
                       bundlePath: String = Bundle.main.bundlePath) {
        let action = LoginItemPolicy.toggleAction(for: status, bundlePath: bundlePath)
        // Copies outside /Applications never register (the item is
        // disabled there; this is a second line of defence).
        if action == .none { return }
        // Any explicit choice replaces the first-launch default.
        defaults.set(true, forKey: LoginItemPolicy.defaultAppliedKey)
        do {
            switch action {
            case .register:
                try SMAppService.mainApp.register()
                if LoginItemPolicy.registrationApplied(statusAfter: status) {
                    defaults.set(bundlePath, forKey: LoginItemPolicy.registeredPathKey)
                }
                if LoginItemPolicy.shouldOpenSystemSettings(afterRegister: status) {
                    SMAppService.openSystemSettingsLoginItems()
                }
            case .unregister:
                try SMAppService.mainApp.unregister()
                defaults.removeObject(forKey: LoginItemPolicy.registeredPathKey)
            case .openSystemSettings:
                SMAppService.openSystemSettingsLoginItems()
            case .none:
                return
            }
        } catch {
            SystemActions.showError(title: "Could not change Open at Login",
                                    message: error.localizedDescription)
        }
    }

    /// Updates the menu item's title, enabled state, check mark and tooltip
    /// from the current status.
    static func update(_ item: NSMenuItem, bundlePath: String = Bundle.main.bundlePath) {
        let model = LoginItemPolicy.menuItem(status: status, bundlePath: bundlePath)
        if item.title != model.title { item.title = model.title }
        item.isEnabled = model.isEnabled
        switch model.state {
        case .on: item.state = .on
        case .off: item.state = .off
        case .mixed: item.state = .mixed
        }
        item.toolTip = model.toolTip
    }
}
