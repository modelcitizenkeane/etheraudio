// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Applies SingleInstancePolicy at launch: if an earlier copy of EtherAudio.app
// (same bundle id, any path) is running, activate it, ask it to show its
// routing window, and tell the caller to quit. Main actor only; called once
// from applicationDidFinishLaunching, before the status item exists.

import AppKit

@MainActor
enum SingleInstanceGuard {
    /// Returns true when another copy runs and this launch should quit.
    static func handOverToRunningCopy() -> Bool {
        // A bare executable run outside its bundle (development) has no
        // bundle id: nothing to compare against.
        guard let bundleID = Bundle.main.bundleIdentifier, !bundleID.isEmpty else { return false }
        let running = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID)
        let own = instance(NSRunningApplication.current)
        guard let target = SingleInstancePolicy.instanceToActivate(own: own, others: running.map { instance($0) }),
              let app = running.first(where: { $0.processIdentifier == target.pid }) else {
            return false
        }
        NSLog("EtherAudio: another copy is already running (pid %d, %@); switching to it and quitting this one (%@)",
              target.pid, target.bundlePath, own.bundlePath)
        _ = app.activate()
        // The running copy is a menu bar app with no Dock icon, so
        // activating it alone shows nothing; it opens its routing window
        // when it gets this notification (AppDelegate.reopenRequested).
        DistributedNotificationCenter.default().postNotificationName(
            Notification.Name(SingleInstancePolicy.reopenNotificationName),
            object: nil, userInfo: nil, deliverImmediately: true)
        return true
    }

    private static func instance(_ app: NSRunningApplication) -> AppInstance {
        AppInstance(pid: app.processIdentifier,
                    launchDate: app.launchDate,
                    bundlePath: app.bundleURL?.path ?? "",
                    isTerminated: app.isTerminated)
    }
}
