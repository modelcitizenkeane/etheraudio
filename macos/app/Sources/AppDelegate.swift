// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Application delegate: owns the menu bar status item, its menu, the status
// poller and the routing window (SPEC section 10).
//
// Menu layout:
//   EtherAudio 0.0.1                (disabled header)
//   Engine: running · v0.0.1 · …    (disabled status lines, updated live)
//   Clock: …
//   Driver: …
//   Network: …
//   Streams: …
//   ---
//   Open Routing…                   Cmd-R
//   Open in Browser
//   Open Audio MIDI Setup
//   View Log
//   ---
//   Open at Login                   (check mark; LoginItemController)
//   ---
//   Quit EtherAudio                 Cmd-Q
//
// All UI work happens on the main thread. The poller performs its network
// request off the main thread and calls back on main with a finished result,
// so updating the menu is just a few string assignments.

import AppKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    /// App version from Info.plist (CFBundleShortVersionString), "0.0.1".
    static var appVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.1"
    }

    private let client = StatusClient()
    private var statusItem: NSStatusItem?
    private let menu = NSMenu(title: "EtherAudio")
    /// Disabled menu items that show the status lines. Reused across updates
    /// (titles change; items are added/removed only if the line count
    /// changes).
    private var statusLineItems: [NSMenuItem] = []
    /// Separator after the status lines; status items are inserted before it.
    private let statusSeparator = NSMenuItem.separator()
    private var routingWindow: RoutingWindowController?
    /// "Open at Login" toggle; its check mark is refreshed when the menu opens.
    private var loginItemMenuItem: NSMenuItem?
    /// Last presentation applied, to skip redundant UI updates.
    private var lastPresentation: StatusPresentation?

    // MARK: - NSApplicationDelegate

    func applicationDidFinishLaunching(_ notification: Notification) {
        installMainMenu()
        // Register as a login item on the first launch of the installed
        // copy, so the status icon comes back after a reboot (SPEC 10).
        LoginItemController.applyFirstLaunchDefault()
        buildStatusItem()

        client.onUpdate = { [weak self] connection in
            self?.apply(StatusPresenter.present(connection))
        }
        apply(StatusPresenter.present(.connecting))
        client.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        client.stop()
    }

    /// Menu bar apps keep running when the routing window closes.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    /// Re-launching the app from Finder/Launchpad while it runs opens the
    /// routing window, since there is no Dock icon to click.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            openRouting(nil)
        }
        return true
    }

    // MARK: - Status item and menu

    private func buildStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.imagePosition = .imageOnly
        item.menu = menu
        statusItem = item

        menu.autoenablesItems = false
        menu.delegate = self

        let header = NSMenuItem(title: "EtherAudio \(Self.appVersion)", action: nil, keyEquivalent: "")
        header.isEnabled = false
        menu.addItem(header)

        menu.addItem(statusSeparator)

        menu.addItem(actionItem("Open Routing…", #selector(openRouting(_:)), key: "r"))
        menu.addItem(actionItem("Open in Browser", #selector(openInBrowser(_:))))
        menu.addItem(actionItem("Open Audio MIDI Setup", #selector(openAudioMIDISetup(_:))))
        menu.addItem(actionItem("View Log", #selector(viewLog(_:))))
        menu.addItem(NSMenuItem.separator())
        let loginItem = actionItem(LoginItemPolicy.menuTitle, #selector(toggleOpenAtLogin(_:)))
        LoginItemController.update(loginItem)
        menu.addItem(loginItem)
        loginItemMenuItem = loginItem
        menu.addItem(NSMenuItem.separator())
        menu.addItem(actionItem("Quit EtherAudio", #selector(quit(_:)), key: "q"))
    }

    private func actionItem(_ title: String, _ action: Selector, key: String = "") -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.target = self
        item.isEnabled = true
        return item
    }

    /// Applies a presentation to the status item and menu. Main thread only;
    /// cheap (no IO).
    private func apply(_ presentation: StatusPresentation) {
        guard presentation != lastPresentation else { return }
        lastPresentation = presentation

        if let button = statusItem?.button {
            if let image = NSImage(systemSymbolName: presentation.symbolName,
                                   accessibilityDescription: presentation.tooltip) {
                // Template rendering: the menu bar tints it for light/dark
                // mode and the highlighted state.
                image.isTemplate = true
                button.image = image
                button.title = ""
            } else {
                // SF Symbols missing (should not happen on macOS 13+).
                button.image = nil
                button.title = presentation.health == .unreachable ? "EA!" : "EA"
            }
            button.toolTip = presentation.tooltip
            button.setAccessibilityLabel(presentation.tooltip)
        }

        updateStatusLines(presentation.lines)
    }

    /// Updates the disabled status lines in place, inserting or removing
    /// items when the number of lines changes. Works while the menu is open.
    private func updateStatusLines(_ lines: [String]) {
        while statusLineItems.count > lines.count {
            let item = statusLineItems.removeLast()
            menu.removeItem(item)
        }
        while statusLineItems.count < lines.count {
            let item = NSMenuItem(title: "", action: nil, keyEquivalent: "")
            item.isEnabled = false
            let index = menu.index(of: statusSeparator)
            menu.insertItem(item, at: index >= 0 ? index : menu.numberOfItems)
            statusLineItems.append(item)
        }
        for (item, line) in zip(statusLineItems, lines) where item.title != line {
            item.title = line
        }
    }

    // MARK: - NSMenuDelegate

    func menuWillOpen(_ menu: NSMenu) {
        // Fresh data while the user looks at the menu; the result arrives
        // asynchronously and updates the open menu.
        client.refreshNow()
        // The user may have changed it in System Settings meanwhile.
        if let item = loginItemMenuItem {
            LoginItemController.update(item)
        }
    }

    // MARK: - Actions

    @objc func openRouting(_ sender: Any?) {
        if routingWindow == nil {
            routingWindow = RoutingWindowController(homeURL: client.baseURL)
        }
        routingWindow?.present()
    }

    @objc func openInBrowser(_ sender: Any?) {
        SystemActions.openInBrowser(client.baseURL)
    }

    @objc func openAudioMIDISetup(_ sender: Any?) {
        SystemActions.openAudioMIDISetup()
    }

    @objc func viewLog(_ sender: Any?) {
        SystemActions.openLogFile()
    }

    @objc func toggleOpenAtLogin(_ sender: Any?) {
        LoginItemController.toggle()
        if let item = loginItemMenuItem {
            LoginItemController.update(item)
        }
    }

    @objc func quit(_ sender: Any?) {
        NSApp.terminate(nil)
    }

    // MARK: - Main menu

    /// Accessory apps show no menu bar, but key equivalents are still routed
    /// through the main menu. Installing standard Edit and Window menus makes
    /// Cmd-C/V/X/A/Z work in the routing web UI's text fields, and Cmd-W /
    /// Cmd-R work in the routing window.
    private func installMainMenu() {
        let mainMenu = NSMenu(title: "Main")

        let appMenuItem = NSMenuItem()
        let appMenu = NSMenu(title: "EtherAudio")
        appMenu.addItem(withTitle: "Quit EtherAudio",
                        action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appMenuItem.submenu = appMenu
        mainMenu.addItem(appMenuItem)

        let editMenuItem = NSMenuItem()
        let editMenu = NSMenu(title: "Edit")
        editMenu.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        let redo = editMenu.addItem(withTitle: "Redo", action: Selector(("redo:")), keyEquivalent: "z")
        redo.keyEquivalentModifierMask = [.command, .shift]
        editMenu.addItem(NSMenuItem.separator())
        editMenu.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editMenuItem.submenu = editMenu
        mainMenu.addItem(editMenuItem)

        let windowMenuItem = NSMenuItem()
        let windowMenu = NSMenu(title: "Window")
        windowMenu.addItem(withTitle: "Reload",
                           action: #selector(RoutingWindowController.reloadRouting(_:)), keyEquivalent: "r")
        windowMenu.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        windowMenu.addItem(withTitle: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        windowMenuItem.submenu = windowMenu
        mainMenu.addItem(windowMenuItem)

        NSApp.mainMenu = mainMenu
        NSApp.windowsMenu = windowMenu
    }
}
