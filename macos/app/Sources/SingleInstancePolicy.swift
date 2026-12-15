// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Single-instance decision for the menu bar app. Pure Foundation code with
// no AppKit dependency, so it is unit tested on any platform (see
// Tests/main.swift). SingleInstanceGuard.swift applies it with
// NSRunningApplication.
//
// Two copies of EtherAudio.app can run at once: Launch Services treats every
// copy on disk as its own app, so opening /Applications/EtherAudio.app while
// a build folder copy runs (or the other way round) starts a second process
// with a second menu bar icon. Rule: on launch, if another process with the
// same bundle id was launched earlier, this launch activates that one, asks
// it to show its routing window, and quits. Comparing launch order (instead
// of "any other copy wins") means two copies started at the same moment
// cannot both quit: exactly one of them is the earliest.

import Foundation

/// What the guard needs to know about one running copy of the app.
struct AppInstance: Equatable {
    var pid: Int32
    /// When Launch Services launched it; nil if unknown.
    var launchDate: Date?
    /// Path of the copy's bundle (for the log message only).
    var bundlePath: String
    var isTerminated: Bool = false
}

enum SingleInstancePolicy {
    /// Distributed notification the quitting copy posts; the running copy
    /// answers it like a reopen from Finder (it shows the routing window).
    static let reopenNotificationName = "org.fnlm.etheraudio.app.reopen"

    /// Whether the quitting copy asks the running one to show its routing
    /// window. Not when macOS started this copy as a login item: two login
    /// items for the same app (for example one left from the bundle id that
    /// builds before the rename used, which macOS may keep, SPEC 11) must not
    /// open the routing window at every login. A launch from Finder or
    /// Launchpad still shows it.
    static func shouldShowRunningCopy(launchedAsLoginItem: Bool) -> Bool {
        !launchedAsLoginItem
    }

    /// True when `a` was launched before `b`. Earlier launch date first;
    /// when a date is missing or the dates are equal, the lower pid first,
    /// so the order is total and the same in both processes.
    static func launchedBefore(_ a: AppInstance, _ b: AppInstance) -> Bool {
        if let da = a.launchDate, let db = b.launchDate, da != db {
            return da < db
        }
        return a.pid < b.pid
    }

    /// The running copy this launch hands over to, or nil to keep running.
    /// `others` may include `own` (NSRunningApplication lists every process
    /// with the bundle id, this one too); it is skipped by pid, as are
    /// copies that are already quitting.
    static func instanceToActivate(own: AppInstance, others: [AppInstance]) -> AppInstance? {
        others
            .filter { $0.pid != own.pid && !$0.isTerminated && launchedBefore($0, own) }
            .min(by: launchedBefore)
    }
}
