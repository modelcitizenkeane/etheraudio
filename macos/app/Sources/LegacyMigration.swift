// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// One-time move of the menu bar app's own data from the bundle id that
// EtherAudio used before the identifier rename (0.0.2-alpha.1, alpha.2, the
// alpha.3 test builds and the alpha.4 test builds made before the rename) to
// the current one (docs/SPEC.md
// sections 2, 10 and 11). Pure Foundation code, unit tested in
// Tests/main.swift; AppDelegate runs it once at launch, before anything reads
// user defaults or opens the routing window.
//
// What moves:
// - Every key of the old user defaults domain (the routing window's frame,
//   anything AppKit stored for the app) that the new domain does not have
//   yet. The new domain always wins.
// - The Open at Login choice, translated rather than copied. A login item
//   belongs to a bundle id, so the registration of the old id does not count
//   for the new one:
//     * the old app had registered it (a registered path is recorded; the
//       user wants it on): nothing is copied, so this launch registers the
//       new id as on a first install (LoginItemPolicy.launchAction returns
//       .register);
//     * the default had been applied but no path is recorded (the user
//       turned it off in the menu, which removes the path): the flag is
//       copied, so it stays off.
//   Turning it off in System Settings instead of the menu leaves the path
//   recorded, so the new id turns it on again once; the menu turns it off.
// - The routing window's web data (~/Library/WebKit/<old id>, which holds
//   the page's localStorage: which devices are collapsed, SPEC 12.2), copied
//   to the new id's folder when that does not exist yet.
//
// A flag in the new domain records that this ran, so it runs once. The old
// domain and folder are left as they were (an older build still finds its
// settings); uninstall.sh --purge deletes both.

import Foundation

enum LegacyMigration {
    /// The menu bar app's bundle id before the rename: its user defaults
    /// domain and the name of its ~/Library/WebKit folder.
    static let legacyBundleID = "church.thebarn.etheraudio.app"
    /// User defaults key in the new domain: true once the migration ran.
    static let doneKey = "LegacyDataMigrated"

    /// The values to write into the new domain. `legacy` is the old domain
    /// (nil when it does not exist), `current` the new domain's persistent
    /// values. Empty when the migration already ran.
    static func valuesToWrite(legacy: [String: Any]?, current: [String: Any]) -> [String: Any] {
        if current[doneKey] as? Bool == true { return [:] }
        var out: [String: Any] = [doneKey: true]
        guard let legacy = legacy else { return out }

        let loginKeys: Set<String> = [LoginItemPolicy.defaultAppliedKey, LoginItemPolicy.registeredPathKey]
        for (key, value) in legacy where current[key] == nil && key != doneKey && !loginKeys.contains(key) {
            out[key] = value
        }

        // Open at Login: only when the new domain has not decided yet.
        if current[LoginItemPolicy.defaultAppliedKey] == nil,
           legacy[LoginItemPolicy.defaultAppliedKey] as? Bool == true {
            let path = legacy[LoginItemPolicy.registeredPathKey] as? String ?? ""
            if path.isEmpty {
                // Applied and nothing registered: turned off in the menu
                // (which removes the path). Keep it off.
                out[LoginItemPolicy.defaultAppliedKey] = true
            }
            // A recorded path means it was on when the old app last changed
            // it: copy nothing, so the new id registers on this launch.
        }
        return out
    }

    /// Reads the old domain, writes what `valuesToWrite` returns into
    /// `defaults` (whose persistent domain is `domainName`) and returns the
    /// keys written, sorted. Does nothing when the app still runs under the
    /// old bundle id.
    @discardableResult
    static func migrateDefaults(defaults: UserDefaults, domainName: String,
                                legacy: [String: Any]?) -> [String] {
        guard domainName != legacyBundleID else { return [] }
        let current = defaults.persistentDomain(forName: domainName) ?? [:]
        let values = valuesToWrite(legacy: legacy, current: current)
        for (key, value) in values {
            defaults.set(value, forKey: key)
        }
        return values.keys.sorted()
    }

    /// Copies `<webKitDir>/<legacyBundleID>` to `<webKitDir>/<newBundleID>`
    /// when the first exists and the second does not. Returns true when it
    /// copied. Errors are logged and leave the new folder absent (WebKit then
    /// starts with empty data, as on a first install).
    @discardableResult
    static func migrateWebKitData(webKitDir: URL, newBundleID: String,
                                  fileManager: FileManager = .default) -> Bool {
        guard newBundleID != legacyBundleID, !newBundleID.isEmpty else { return false }
        let old = webKitDir.appendingPathComponent(legacyBundleID, isDirectory: true)
        let new = webKitDir.appendingPathComponent(newBundleID, isDirectory: true)
        var isDir: ObjCBool = false
        guard fileManager.fileExists(atPath: old.path, isDirectory: &isDir), isDir.boolValue,
              !fileManager.fileExists(atPath: new.path) else { return false }
        do {
            try fileManager.copyItem(at: old, to: new)
            return true
        } catch {
            NSLog("EtherAudio: could not copy the routing window data from %@: %@",
                  old.path, error.localizedDescription)
            try? fileManager.removeItem(at: new)
            return false
        }
    }

    /// Runs both steps once for the running app (called from
    /// applicationDidFinishLaunching).
    static func runAtLaunch(bundleID: String?) {
        guard let bundleID = bundleID, !bundleID.isEmpty, bundleID != legacyBundleID else { return }
        let defaults = UserDefaults.standard
        let current = defaults.persistentDomain(forName: bundleID) ?? [:]
        if current[doneKey] as? Bool == true { return }
        // Before the flag is written, so a failed copy is not retried forever
        // but also never skipped on the first run.
        if let library = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first {
            if migrateWebKitData(webKitDir: library.appendingPathComponent("WebKit", isDirectory: true),
                                 newBundleID: bundleID) {
                NSLog("EtherAudio: copied the routing window data of %@", legacyBundleID)
            }
        }
        let legacy = defaults.persistentDomain(forName: legacyBundleID)
        let written = migrateDefaults(defaults: defaults, domainName: bundleID, legacy: legacy)
        if legacy != nil {
            NSLog("EtherAudio: moved settings from %@: %@", legacyBundleID,
                  written.joined(separator: ", "))
        }
    }
}
