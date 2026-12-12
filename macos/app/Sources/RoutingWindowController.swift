// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The "Routing" window: a WKWebView showing the engine's web UI at
// http://127.0.0.1:47800/ (SPEC sections 7.8, 10 and 12). The menu opens it
// on a tab: #receive (Open Routing), #send (Send from this Mac) or
// #settings (the Custom… items).
//
// Only the local engine origin is displayed inside the window. Links to any
// other host open in the user's default browser. When the engine is not
// reachable the window shows a small built-in page with a Retry button.

import AppKit
import WebKit

@MainActor
final class RoutingWindowController: NSWindowController, NSWindowDelegate, WKNavigationDelegate, WKUIDelegate {
    /// Address of the engine web UI.
    let homeURL: URL

    private let webView: WKWebView
    /// True once the web UI (not the error page) has been loaded at least once.
    private var hasLoadedHome = false
    /// The tab the window was last asked to show.
    private var currentTab: MenuModel.Tab = .receive
    /// Called on the main thread with true when the window is shown and
    /// false when it closes (the app polls fast only while it is open).
    var onVisibilityChange: ((Bool) -> Void)?

    init(homeURL: URL) {
        self.homeURL = homeURL

        let configuration = WKWebViewConfiguration()
        // Persistent store: the page keeps which devices are collapsed in
        // localStorage (key "ea.collapsed", SPEC 12.2), and that must survive
        // quitting the app, logging out and rebooting, as it does in a
        // browser. A fresh UI after an upgrade does not need a throwaway
        // store: the engine serves the UI with "Cache-Control: no-store" and
        // loadHome() uses .reloadIgnoringLocalCacheData.
        configuration.websiteDataStore = WKWebsiteDataStore.default()
        let webView = WKWebView(frame: NSRect(x: 0, y: 0, width: 1100, height: 720),
                                configuration: configuration)
        webView.autoresizingMask = [.width, .height]
        webView.allowsBackForwardNavigationGestures = false
        webView.allowsMagnification = true
        self.webView = webView

        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1100, height: 720),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable],
                              backing: .buffered,
                              defer: false)
        window.title = "EtherAudio Routing"
        window.minSize = NSSize(width: 640, height: 400)
        window.isReleasedWhenClosed = false
        window.contentView = webView
        window.center()
        // Restores size/position from previous runs (stored in user defaults).
        window.setFrameAutosaveName("EtherAudioRoutingWindow")

        super.init(window: window)

        window.delegate = self
        webView.navigationDelegate = self
        webView.uiDelegate = self
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    /// Shows the window on `tab`, loading the web UI if it is not loaded
    /// yet, and brings the (accessory) app to the front. When the UI is
    /// already loaded, only the fragment changes (a same-document
    /// navigation: the page keeps its state and the UI switches tabs).
    func present(tab: MenuModel.Tab = .receive) {
        currentTab = tab
        if !hasLoadedHome || webView.url?.fragment != tab.rawValue {
            loadHome()
        }
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
        NSApp.activate()
        onVisibilityChange?(true)
    }

    /// Menu / keyboard action (Cmd-R): reload the web UI.
    @objc func reloadRouting(_ sender: Any?) {
        if hasLoadedHome {
            webView.reloadFromOrigin()
        } else {
            loadHome()
        }
    }

    private func loadHome() {
        var request = URLRequest(url: MenuModel.routingURL(base: homeURL, tab: currentTab))
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.timeoutInterval = 5
        webView.load(request)
    }

    // MARK: - NSWindowDelegate

    func windowWillClose(_ notification: Notification) {
        // Load a blank page so the web UI stops its own polling timers while
        // the window is closed; it is reloaded on the next present().
        webView.loadHTMLString("<!DOCTYPE html><html><body></body></html>", baseURL: nil)
        hasLoadedHome = false
        onVisibilityChange?(false)
    }

    // MARK: - WKNavigationDelegate

    func webView(_ webView: WKWebView,
                 decidePolicyFor navigationAction: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = navigationAction.request.url else {
            decisionHandler(.cancel)
            return
        }
        if isAllowedInWindow(url) {
            decisionHandler(.allow)
            return
        }
        // External link: hand it to the default browser, keep the window on
        // the local UI.
        if let scheme = url.scheme?.lowercased(), ["http", "https", "mailto"].contains(scheme) {
            NSWorkspace.shared.open(url)
        }
        decisionHandler(.cancel)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        if let url = webView.url, isEngineOrigin(url) {
            hasLoadedHome = true
        }
    }

    func webView(_ webView: WKWebView,
                 didFailProvisionalNavigation navigation: WKNavigation!,
                 withError error: Error) {
        if Self.isIgnorable(error) { return }
        showUnreachablePage(error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        if Self.isIgnorable(error) { return }
        showUnreachablePage(error)
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        // The web content process crashed; start over.
        hasLoadedHome = false
        loadHome()
    }

    // MARK: - WKUIDelegate

    /// `window.open()` / target=_blank: open in the default browser instead
    /// of creating a second web view.
    func webView(_ webView: WKWebView,
                 createWebViewWith configuration: WKWebViewConfiguration,
                 for navigationAction: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let url = navigationAction.request.url {
            if isEngineOrigin(url) {
                webView.load(URLRequest(url: url))
            } else {
                NSWorkspace.shared.open(url)
            }
        }
        return nil
    }

    /// JavaScript `alert()` support for the web UI.
    func webView(_ webView: WKWebView,
                 runJavaScriptAlertPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping () -> Void) {
        let alert = NSAlert()
        alert.messageText = "EtherAudio"
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        if let window = window {
            alert.beginSheetModal(for: window) { _ in completionHandler() }
        } else {
            _ = alert.runModal()
            completionHandler()
        }
    }

    /// JavaScript `confirm()` support (e.g. "Delete this stream?").
    func webView(_ webView: WKWebView,
                 runJavaScriptConfirmPanelWithMessage message: String,
                 initiatedByFrame frame: WKFrameInfo,
                 completionHandler: @escaping (Bool) -> Void) {
        let alert = NSAlert()
        alert.messageText = "EtherAudio"
        alert.informativeText = message
        alert.addButton(withTitle: "OK")
        alert.addButton(withTitle: "Cancel")
        if let window = window {
            alert.beginSheetModal(for: window) { response in
                completionHandler(response == .alertFirstButtonReturn)
            }
        } else {
            completionHandler(alert.runModal() == .alertFirstButtonReturn)
        }
    }

    // MARK: - Helpers

    /// True for URLs on the engine's own origin (scheme, host and port).
    private func isEngineOrigin(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased(), scheme == homeURL.scheme?.lowercased(),
              let host = url.host?.lowercased() else {
            return false
        }
        let homeHost = homeURL.host?.lowercased() ?? ""
        let sameHost = host == homeHost || (host == "localhost" && homeHost == "127.0.0.1")
        return sameHost && (url.port ?? 80) == (homeURL.port ?? 80)
    }

    /// The window may show the engine origin and our own inline error page.
    private func isAllowedInWindow(_ url: URL) -> Bool {
        if isEngineOrigin(url) { return true }
        let scheme = url.scheme?.lowercased() ?? ""
        return scheme == "about" || scheme == "data"
    }

    private func showUnreachablePage(_ error: Error) {
        hasLoadedHome = false
        let target = Self.htmlEscape(MenuModel.routingURL(base: homeURL, tab: currentTab).absoluteString)
        let detail = Self.htmlEscape(error.localizedDescription)
        let html = """
        <!DOCTYPE html>
        <html><head><meta charset="utf-8"><title>EtherAudio</title>
        <style>
          :root { color-scheme: light dark; }
          body { font: 14px -apple-system, system-ui, sans-serif; margin: 0;
                 display: flex; align-items: center; justify-content: center; height: 100vh; }
          main { max-width: 480px; text-align: center; padding: 24px; }
          h1 { font-size: 20px; font-weight: 600; }
          p { opacity: 0.8; line-height: 1.4; }
          code { font: 12px ui-monospace, Menlo, monospace; }
          a.button { display: inline-block; margin-top: 12px; padding: 6px 18px; border-radius: 6px;
                     background: #0A62D0; color: #FFFFFF; text-decoration: none; }
          @media (prefers-color-scheme: dark) {
            body { background: #080B1D; color: #F5F7FF; }
            a.button { background: #36D8D2; color: #080B1D; }
          }
        </style></head>
        <body><main>
          <h1>The EtherAudio engine is not reachable</h1>
          <p>Could not load <code>\(target)</code>.<br>\(detail)</p>
          <p>The engine (<code>etheraudiod</code>) runs as a launchd daemon. Check
             <b>View Log</b> in the EtherAudio menu, or reinstall EtherAudio.</p>
          <a class="button" href="\(target)">Retry</a>
        </main></body></html>
        """
        webView.loadHTMLString(html, baseURL: nil)
    }

    /// Cancelled navigations (a reload superseding a load) and loads stopped
    /// by our own navigation policy are not failures worth showing.
    private static func isIgnorable(_ error: Error) -> Bool {
        let nsError = error as NSError
        if nsError.domain == NSURLErrorDomain && nsError.code == NSURLErrorCancelled {
            return true
        }
        // WebKitErrorFrameLoadInterruptedByPolicyChange
        if nsError.domain == "WebKitErrorDomain" && nsError.code == 102 {
            return true
        }
        return false
    }

    private static func htmlEscape(_ s: String) -> String {
        var out = ""
        out.reserveCapacity(s.count)
        for ch in s {
            switch ch {
            case "&": out += "&amp;"
            case "<": out += "&lt;"
            case ">": out += "&gt;"
            case "\"": out += "&quot;"
            case "'": out += "&#39;"
            default: out.append(ch)
            }
        }
        return out
    }
}
