// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Application delegate: owns the menu bar status item, its menu, the status
// poller and the routing window (docs/SPEC.md section 10).
//
// Menu layout:
//   EtherAudio 0.0.2-alpha.6              (disabled header)
//   Engine: running · v0.0.2-alpha.6 · …  (disabled status lines, updated live:
//   Clock: …                               engine, clock, clock warnings, driver, network,
//   Driver: …                              network warnings, device size, receive buffer,
//   Device: 64 outputs, 64 inputs          sending, routes, lock, warnings)
//   Receive buffer: 5 ms (apps see …)
//   Routes: 22 receiving, …
//   ---
//   Open Routing…                         Cmd-R (#receive)
//   Send from this Mac…                   (#send)
//   ---
//   Lock Routing                          (check mark when locked)
//   Presets                             > presets, Save Current Routing as Preset…
//   Device Channels                     > 2 x 2 … 256 x 256, Custom…
//   Receive Buffer                      > 3, 5, 10, 20, 50 ms, note, Custom…
//   Restart Core Audio…
//   ---
//   Open in Browser
//   Open Audio MIDI Setup
//   View Log
//   ---
//   Open at Login                         (check mark; LoginItemController;
//                                          disabled outside /Applications)
//   ---
//   About EtherAudio
//   Quit EtherAudio                       Cmd-Q
//
// All UI work happens on the main thread. The poller and the API client
// perform their network requests off the main thread and call back on main
// with a finished result, so updating the menu is just a few string
// assignments.

import AppKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate {
    /// App version from Info.plist (CFBundleShortVersionString), e.g.
    /// "0.0.2-alpha.6".
    static var appVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.2-alpha.6"
    }

    private let client = StatusClient()
    private let api = APIClient()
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
    /// Latest poll result; drives the control menus.
    private var connection: EngineConnection = .connecting
    /// Tracks how long the audio device has been out of step (SPEC 10).
    private var syncWatch = DeviceSyncWatch()
    /// The status menu is open (between menuWillOpen and menuDidClose).
    private var menuIsOpen = false
    /// The routing window is open.
    private var routingWindowIsOpen = false

    // Control menus (SPEC 10).
    private var lockItem: NSMenuItem?
    private var presetsItem: NSMenuItem?
    private let presetsMenu = NSMenu(title: "Presets")
    private var channelsItem: NSMenuItem?
    private let channelsMenu = NSMenu(title: "Device Channels")
    private var bufferItem: NSMenuItem?
    private let bufferMenu = NSMenu(title: "Receive Buffer")
    /// Last preset list fetched (nil until the first answer).
    private var presetList: [PresetSummary]?
    private var presetsError: String?

    /// The brand template image (StatusIconTemplate.png and @2x) from the
    /// app's Resources, if present.
    private lazy var brandStatusImage: NSImage? = {
        guard let image = NSImage(named: StatusPresenter.templateImageName) else { return nil }
        image.isTemplate = true
        image.size = NSSize(width: 18, height: 18)
        return image
    }()

    /// The current status, when the engine answered.
    private var status: EngineStatus? {
        if case .online(let s, _) = connection { return s }
        return nil
    }

    // MARK: - NSApplicationDelegate

    func applicationDidFinishLaunching(_ notification: Notification) {
        // One copy at a time: if another EtherAudio.app (any path, same
        // bundle id) was launched earlier, switch to it and quit before
        // adding a second menu bar icon (SingleInstancePolicy.swift).
        if SingleInstanceGuard.handOverToRunningCopy(
            launchedAsLoginItem: SingleInstanceGuard.launchedAsLoginItem()) {
            NSApp.terminate(nil)
            return
        }
        // Once: settings, Open at Login choice and routing window data of
        // the bundle id used before the rename (LegacyMigration.swift).
        // Before anything below reads user defaults.
        LegacyMigration.runAtLaunch(bundleID: Bundle.main.bundleIdentifier)
        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(reopenRequested(_:)),
            name: Notification.Name(SingleInstancePolicy.reopenNotificationName), object: nil)

        installMainMenu()
        // Register as a login item on the first launch of the installed
        // copy, so the status icon comes back after a reboot (SPEC 10), and
        // move a login item registered by another copy to this one.
        LoginItemController.applyLaunchPolicy()
        buildStatusItem()

        client.onUpdate = { [weak self] connection in
            self?.handle(connection)
        }
        handle(.connecting)
        client.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        DistributedNotificationCenter.default().removeObserver(self)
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

    /// Another copy of the app was opened and quit in favour of this one
    /// (SingleInstanceGuard): answer like a reopen from Finder.
    @objc func reopenRequested(_ notification: Notification) {
        openRouting(nil)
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
        menu.addItem(actionItem("Send from this Mac…", #selector(openSend(_:))))
        menu.addItem(NSMenuItem.separator())

        let lock = actionItem("Lock Routing", #selector(toggleLock(_:)))
        menu.addItem(lock)
        lockItem = lock

        presetsMenu.autoenablesItems = false
        presetsMenu.delegate = self
        let presets = NSMenuItem(title: "Presets", action: nil, keyEquivalent: "")
        presets.submenu = presetsMenu
        menu.addItem(presets)
        presetsItem = presets
        rebuildPresetsMenu()

        channelsMenu.autoenablesItems = false
        for (index, preset) in MenuModel.channelPresets.enumerated() {
            let item = actionItem(preset.title, #selector(channelPresetChosen(_:)))
            item.tag = index
            channelsMenu.addItem(item)
        }
        channelsMenu.addItem(NSMenuItem.separator())
        channelsMenu.addItem(actionItem("Custom…", #selector(openSettings(_:))))
        let channels = NSMenuItem(title: "Device Channels", action: nil, keyEquivalent: "")
        channels.submenu = channelsMenu
        menu.addItem(channels)
        channelsItem = channels

        bufferMenu.autoenablesItems = false
        for (index, ms) in MenuModel.bufferPresets.enumerated() {
            let item = actionItem(MenuModel.bufferTitle(ms), #selector(bufferPresetChosen(_:)))
            item.tag = index
            bufferMenu.addItem(item)
        }
        let note = NSMenuItem(title: MenuModel.bufferNote, action: nil, keyEquivalent: "")
        note.isEnabled = false
        bufferMenu.addItem(note)
        bufferMenu.addItem(NSMenuItem.separator())
        bufferMenu.addItem(actionItem("Custom…", #selector(openSettings(_:))))
        let buffer = NSMenuItem(title: "Receive Buffer", action: nil, keyEquivalent: "")
        buffer.submenu = bufferMenu
        menu.addItem(buffer)
        bufferItem = buffer

        menu.addItem(actionItem("Restart Core Audio…", #selector(restartCoreAudio(_:))))
        menu.addItem(NSMenuItem.separator())

        menu.addItem(actionItem("Open in Browser", #selector(openInBrowser(_:))))
        menu.addItem(actionItem("Open Audio MIDI Setup", #selector(openAudioMIDISetup(_:))))
        menu.addItem(actionItem("View Log", #selector(viewLog(_:))))
        menu.addItem(NSMenuItem.separator())
        let loginItem = actionItem(LoginItemPolicy.menuTitle, #selector(toggleOpenAtLogin(_:)))
        LoginItemController.update(loginItem)
        menu.addItem(loginItem)
        loginItemMenuItem = loginItem
        menu.addItem(NSMenuItem.separator())
        menu.addItem(actionItem("About EtherAudio", #selector(showAbout(_:))))
        menu.addItem(actionItem("Quit EtherAudio", #selector(quit(_:)), key: "q"))
    }

    private func actionItem(_ title: String, _ action: Selector, key: String = "") -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.target = self
        item.isEnabled = true
        return item
    }

    /// Main thread: a new poll result.
    private func handle(_ newConnection: EngineConnection) {
        connection = newConnection
        let notInSync = syncWatch.update(newConnection, now: Date())
        apply(StatusPresenter.present(newConnection, deviceNotInSync: notInSync))
        updateControls()
    }

    /// Applies a presentation to the status item and menu. Main thread only;
    /// cheap (no IO).
    private func apply(_ presentation: StatusPresentation) {
        guard presentation != lastPresentation else { return }
        lastPresentation = presentation

        if let button = statusItem?.button {
            var image: NSImage?
            if presentation.symbolName == StatusPresenter.okSymbol, let brand = brandStatusImage {
                image = brand
            } else if let symbol = NSImage(systemSymbolName: presentation.symbolName,
                                           accessibilityDescription: presentation.tooltip) {
                // Template rendering: the menu bar tints it for light/dark
                // mode and the highlighted state.
                symbol.isTemplate = true
                image = symbol
            }
            if let image = image {
                button.image = image
                button.title = ""
            } else {
                // SF Symbols missing (should not happen on macOS 15+).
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

    /// Check marks, titles and enabled state of the control menus.
    private func updateControls() {
        let s = status
        let online = s != nil

        lockItem?.isEnabled = online
        lockItem?.state = (s?.routingLocked ?? false) ? .on : .off

        presetsItem?.isEnabled = online

        let counts = s.map { $0.configuredCounts }
        channelsItem?.isEnabled = online
        channelsItem?.title = MenuModel.channelsMenuTitle(counts)
        let checkedChannels = MenuModel.checkedChannelPreset(counts)
        for item in channelsMenu.items where item.action == #selector(channelPresetChosen(_:)) {
            item.state = item.tag == checkedChannels ? .on : .off
        }

        let ms = s?.rxLatencyMs
        bufferItem?.isEnabled = online && ms != nil
        bufferItem?.title = MenuModel.bufferMenuTitle(ms)
        let checkedBuffer = MenuModel.checkedBufferPreset(ms)
        for item in bufferMenu.items where item.action == #selector(bufferPresetChosen(_:)) {
            item.state = item.tag == checkedBuffer ? .on : .off
        }
    }

    // MARK: - NSMenuDelegate

    func menuWillOpen(_ menu: NSMenu) {
        guard menu === self.menu else { return }
        // Fresh data while the user looks at the menu (fast polling until
        // it closes); the result arrives asynchronously and updates the
        // open menu.
        menuIsOpen = true
        updatePollingRate()
        client.refreshNow()
        // The user may have changed it in System Settings meanwhile.
        if let item = loginItemMenuItem {
            LoginItemController.update(item)
        }
    }

    func menuDidClose(_ menu: NSMenu) {
        guard menu === self.menu else { return }
        menuIsOpen = false
        updatePollingRate()
    }

    /// Polls every 2 s only while the menu or the routing window is open;
    /// otherwise one check every 10 s keeps the menu bar icon current.
    private func updatePollingRate() {
        client.setActive(menuIsOpen || routingWindowIsOpen)
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === presetsMenu else { return }
        // Show what we have, then refresh from the engine (the answer
        // updates the open submenu).
        rebuildPresetsMenu()
        fetchPresets()
    }

    // MARK: - Presets submenu

    private func fetchPresets() {
        api.send(.get, ["presets"]) { [weak self] response in
            guard let self = self else { return }
            if response.isSuccess, let list = response.decode(PresetList.self) {
                self.presetList = list.presets
                self.presetsError = nil
            } else {
                self.presetsError = response.errorMessage ?? "Could not read the presets."
            }
            self.rebuildPresetsMenu()
        }
    }

    private func rebuildPresetsMenu() {
        presetsMenu.removeAllItems()
        if let list = presetList {
            if list.isEmpty {
                let none = NSMenuItem(title: "No presets saved", action: nil, keyEquivalent: "")
                none.isEnabled = false
                presetsMenu.addItem(none)
            }
            for preset in list {
                let item = actionItem(preset.name, #selector(presetChosen(_:)))
                item.representedObject = preset.name
                item.toolTip = StatusPresenter.plural(preset.routes, "route")
                presetsMenu.addItem(item)
            }
        } else {
            let title = presetsError == nil ? "Loading presets…" : "Presets are not available"
            let loading = NSMenuItem(title: title, action: nil, keyEquivalent: "")
            loading.isEnabled = false
            presetsMenu.addItem(loading)
        }
        presetsMenu.addItem(NSMenuItem.separator())
        presetsMenu.addItem(actionItem("Save Current Routing as Preset…", #selector(savePreset(_:))))
    }

    // MARK: - Actions: routing window and system

    @objc func openRouting(_ sender: Any?) {
        showRouting(.receive)
    }

    @objc func openSend(_ sender: Any?) {
        showRouting(.send)
    }

    @objc func openSettings(_ sender: Any?) {
        showRouting(.settings)
    }

    private func showRouting(_ tab: MenuModel.Tab) {
        if routingWindow == nil {
            let controller = RoutingWindowController(homeURL: client.baseURL)
            controller.onVisibilityChange = { [weak self] isOpen in
                guard let self = self else { return }
                self.routingWindowIsOpen = isOpen
                self.updatePollingRate()
            }
            routingWindow = controller
        }
        routingWindow?.present(tab: tab)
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

    @objc func restartCoreAudio(_ sender: Any?) {
        guard Alerts.confirm(MenuModel.restartCoreAudioQuestion,
                             MenuModel.restartCoreAudioExplanation,
                             button: "Restart Core Audio") else { return }
        SystemActions.restartCoreAudio()
        client.refreshNow()
    }

    @objc func toggleOpenAtLogin(_ sender: Any?) {
        LoginItemController.toggle()
        if let item = loginItemMenuItem {
            LoginItemController.update(item)
        }
    }

    @objc func showAbout(_ sender: Any?) {
        SystemActions.showAbout(version: Self.appVersion)
    }

    @objc func quit(_ sender: Any?) {
        NSApp.terminate(nil)
    }

    // MARK: - Actions: lock

    @objc func toggleLock(_ sender: Any?) {
        guard let s = status else { return }
        let body = LockBody(locked: !s.routingLocked)
        api.send(.put, ["lock"], body: body) { [weak self] response in
            if !response.isSuccess {
                Alerts.error("Could not change the routing lock", response.errorMessage)
            }
            self?.client.refreshNow()
        }
    }

    // MARK: - Actions: device channels

    @objc func channelPresetChosen(_ sender: NSMenuItem) {
        guard MenuModel.channelPresets.indices.contains(sender.tag) else { return }
        let preset = MenuModel.channelPresets[sender.tag]
        if let current = status?.configuredCounts,
           current.outputs == preset.outputs, current.inputs == preset.inputs {
            return
        }
        let (message, info) = MenuModel.channelChangeQuestion(outputs: preset.outputs, inputs: preset.inputs)
        guard Alerts.confirm(message, info, button: "Change") else { return }
        changeChannels(outputs: preset.outputs, inputs: preset.inputs, prune: false)
    }

    private func changeChannels(outputs: Int, inputs: Int, prune: Bool) {
        let body = ChannelsBody(outputs: outputs, inputs: inputs, prune: prune ? true : nil)
        api.send(.put, ["device", "channels"], body: body) { [weak self] response in
            guard let self = self else { return }
            if response.isSuccess {
                self.client.refreshNow()
                return
            }
            if response.status == 409, !prune,
               let conflict = response.decode(ChannelConflictResponse.self),
               let conflicts = conflict.conflicts {
                let title = conflict.error.isEmpty
                    ? "Some routes and sends use channels that would no longer exist." : conflict.error
                if Alerts.confirm(title, MenuModel.conflictText(conflicts),
                                  button: "Remove Them and Change") {
                    self.changeChannels(outputs: outputs, inputs: inputs, prune: true)
                }
                return
            }
            Alerts.error("Could not change the device channels", response.errorMessage)
        }
    }

    // MARK: - Actions: receive buffer

    @objc func bufferPresetChosen(_ sender: NSMenuItem) {
        guard MenuModel.bufferPresets.indices.contains(sender.tag) else { return }
        let ms = MenuModel.bufferPresets[sender.tag]
        // No confirmation: the dropout is short (SPEC 10).
        api.send(.put, ["device", "latency"], body: LatencyBody(rxLatencyMs: ms, playoutLatencyMs: nil)) {
            [weak self] response in
            if !response.isSuccess {
                Alerts.error("Could not change the receive buffer", response.errorMessage)
            }
            self?.client.refreshNow()
        }
    }

    // MARK: - Actions: presets

    @objc func presetChosen(_ sender: NSMenuItem) {
        guard let name = sender.representedObject as? String else { return }
        let path = ["presets", name, "apply"]
        api.send(.post, path, body: PresetApplyBody(dryRun: true)) { [weak self] preview in
            guard let self = self else { return }
            guard preview.isSuccess else {
                Alerts.error("Could not load preset \(name)", preview.errorMessage)
                return
            }
            let result = preview.decode(PresetApplyResult.self)
                ?? PresetApplyResult(added: 0, removed: 0, replaced: 0, unchanged: 0, missing: [])
            let question = MenuModel.presetLoadQuestion(name: name, result: result)
            guard Alerts.confirm(question, "", button: "Load") else { return }
            self.api.send(.post, path, body: PresetApplyBody(dryRun: nil)) { [weak self] response in
                if !response.isSuccess {
                    Alerts.error("Could not load preset \(name)", response.errorMessage)
                }
                self?.client.refreshNow()
            }
        }
    }

    @objc func savePreset(_ sender: Any?) {
        guard let raw = Alerts.askText("Save Current Routing as Preset",
                                       "Name of the preset, for example Sunday.",
                                       button: "Save") else { return }
        guard let name = MenuModel.cleanPresetName(raw) else {
            Alerts.error("Could not save the preset", "Give the preset a name without a slash (/).")
            return
        }
        savePreset(name: name, replace: false)
    }

    private func savePreset(name: String, replace: Bool) {
        let body = PresetSaveBody(name: name, replace: replace ? true : nil)
        api.send(.post, ["presets"], body: body) { [weak self] response in
            guard let self = self else { return }
            if response.isSuccess {
                self.presetList = nil
                self.fetchPresets()
                return
            }
            if response.status == 409, !replace {
                if Alerts.confirm(MenuModel.presetReplaceQuestion(name: name), "", button: "Replace") {
                    self.savePreset(name: name, replace: true)
                }
                return
            }
            Alerts.error("Could not save the preset", response.errorMessage)
        }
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
        let about = appMenu.addItem(withTitle: "About EtherAudio",
                                    action: #selector(showAbout(_:)), keyEquivalent: "")
        about.target = self
        appMenu.addItem(NSMenuItem.separator())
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
