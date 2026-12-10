// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Entry point of EtherAudio.app, the menu bar companion of the EtherAudio
// engine (docs/SPEC.md section 10).
//
// The app is an accessory app (LSUIElement in Info.plist): no Dock icon, no
// menu bar of its own, just the status item created by AppDelegate.
//
// An explicit `@main` type with a `@MainActor` main() (instead of top-level
// code in main.swift) keeps all AppKit calls main-actor isolated, which
// current SDKs require. build-app.sh compiles with `-parse-as-library`.

import AppKit

@main
enum EtherAudioApp {
    @MainActor
    static func main() {
        let application = NSApplication.shared
        // NSApplication.delegate is weak; withExtendedLifetime keeps the
        // delegate alive until run() returns (i.e. for the whole process).
        let delegate = AppDelegate()
        application.delegate = delegate
        // Matches LSUIElement; set explicitly so running the bare executable
        // (outside the bundle, during development) behaves the same.
        application.setActivationPolicy(.accessory)
        withExtendedLifetime(delegate) {
            application.run()
        }
    }
}
