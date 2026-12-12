// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Polls the engine's local HTTP API (`GET /api/v1/status`, SPEC section 7)
// and reports the result on the main thread: every two seconds while the
// menu or the routing window is open (`setActive(true)`), otherwise one slow
// check every ten seconds that keeps the menu bar icon current.
//
// Threading: `start()`, `stop()`, `setActive(_:)` and `refreshNow()` must be
// called on the main thread. Network IO and JSON decoding happen on a
// utility-QoS serial queue (URLSession's delegate queue), so macOS can run
// them on the efficiency cores; only the finished, immutable result hops to
// the main queue, so the menu never blocks on the network.

import Foundation

#if canImport(FoundationNetworking)
import FoundationNetworking // Linux (unit tests only); macOS has URLSession in Foundation.
#endif

/// What the app currently knows about the engine.
enum EngineConnection: Equatable {
    /// No poll has completed yet.
    case connecting
    /// The last poll succeeded. `at` is when it completed.
    case online(EngineStatus, at: Date)
    /// The engine did not answer usefully. `since` is the time of the first
    /// failure in the current run of failures; `reason` describes the latest.
    case offline(reason: String, since: Date)
}

/// Polls `/api/v1/status`: fast while active, slowly in the background.
///
/// `@unchecked Sendable`: the background closures only call the pure static
/// `interpret` function and then hop to the main queue; every mutable
/// property is touched on the main thread only.
final class StatusClient: @unchecked Sendable {
    /// Base URL of the engine API and web UI (SPEC section 2/7).
    static let defaultBaseURL = URL(string: "http://127.0.0.1:47800/")!

    /// Poll interval while the menu or the routing window is open, seconds
    /// (SPEC section 10).
    static let defaultInterval: TimeInterval = 2.0

    /// Poll interval while nothing is open: only the menu bar icon needs
    /// the state, seconds.
    static let defaultBackgroundInterval: TimeInterval = 10.0

    let baseURL: URL
    let statusURL: URL
    /// Interval while active (menu or routing window open).
    let interval: TimeInterval
    /// Interval while inactive (the slow background check for the icon).
    let backgroundInterval: TimeInterval

    /// True while the menu or the routing window is open. Main thread only.
    private(set) var isActive = false

    /// The interval polling uses now.
    var currentInterval: TimeInterval {
        StatusClient.pollInterval(active: isActive, interval: interval,
                                  backgroundInterval: backgroundInterval)
    }

    /// Pure: the poll interval for a given activity state.
    static func pollInterval(active: Bool, interval: TimeInterval,
                             backgroundInterval: TimeInterval) -> TimeInterval {
        active ? interval : max(interval, backgroundInterval)
    }

    /// Called on the main thread after every poll with the new state.
    var onUpdate: ((EngineConnection) -> Void)?

    /// Most recent state; read and written on the main thread only.
    private(set) var current: EngineConnection = .connecting

    private let session: URLSession
    private var timer: Timer?
    /// The request currently in flight, if any. Main thread only. Polls are
    /// skipped while one is outstanding so a hung engine cannot pile up
    /// requests.
    private var inFlight: URLSessionDataTask?

    init(baseURL: URL = StatusClient.defaultBaseURL,
         interval: TimeInterval = StatusClient.defaultInterval,
         backgroundInterval: TimeInterval = StatusClient.defaultBackgroundInterval) {
        self.baseURL = baseURL
        self.statusURL = baseURL.appendingPathComponent("api/v1/status")
        self.interval = interval
        self.backgroundInterval = backgroundInterval

        let config = URLSessionConfiguration.ephemeral
        // Shorter than the poll interval so a stuck request never delays the
        // next poll by more than one tick.
        config.timeoutIntervalForRequest = max(0.5, interval * 0.75)
        config.timeoutIntervalForResource = max(0.5, interval * 0.75)
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.httpMaximumConnectionsPerHost = 1
        // waitsForConnectivity defaults to false: fail fast when the engine
        // is down instead of waiting for "connectivity".
        // Completion handlers (decoding) run on a serial utility-QoS queue.
        let queue = OperationQueue()
        queue.name = "church.thebarn.etheraudio.status"
        queue.maxConcurrentOperationCount = 1
        queue.qualityOfService = .utility
        session = URLSession(configuration: config, delegate: nil, delegateQueue: queue)
    }

    deinit {
        timer?.invalidate()
        session.invalidateAndCancel()
    }

    /// Starts polling: one request immediately, then every
    /// `currentInterval` seconds.
    func start() {
        guard timer == nil else { return }
        scheduleTimer()
        poll()
    }

    /// Stops polling and cancels any outstanding request.
    func stop() {
        timer?.invalidate()
        timer = nil
        inFlight?.cancel()
        inFlight = nil
    }

    /// Switches between the fast rate (menu or routing window open) and
    /// the slow background check. Becoming active polls at once. Before
    /// `start()` (and after `stop()`) only the state is recorded.
    func setActive(_ active: Bool) {
        guard active != isActive else { return }
        isActive = active
        guard timer != nil else { return }
        timer?.invalidate()
        timer = nil
        scheduleTimer()
        if active {
            poll()
        }
    }

    /// Polls right away (e.g. when the menu opens), unless a request is
    /// already outstanding.
    func refreshNow() {
        poll()
    }

    // MARK: - Private

    /// The timer runs in the common run loop modes so it keeps firing while
    /// the status menu is open (menu tracking uses its own run loop mode).
    /// Its tolerance lets macOS coalesce the wake-ups.
    private func scheduleTimer() {
        let every = currentInterval
        let t = Timer(timeInterval: every, repeats: true) { [weak self] _ in
            self?.poll()
        }
        t.tolerance = every * (isActive ? 0.1 : 0.2)
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    private func poll() {
        guard inFlight == nil else { return }

        var request = URLRequest(url: statusURL)
        request.httpMethod = "GET"
        request.setValue("application/json", forHTTPHeaderField: "Accept")

        // The completion handler runs on the utility delegate queue: decode
        // there, then publish on main.
        let task = session.dataTask(with: request) { [weak self] data, response, error in
            let result = StatusClient.interpret(data: data, response: response, error: error)
            guard let client = self else { return }
            DispatchQueue.main.async {
                client.inFlight = nil
                client.publish(result)
            }
        }
        inFlight = task
        task.resume()
    }

    /// Main thread: folds a poll result into `current` and notifies.
    private func publish(_ result: Result<EngineStatus, PollError>) {
        let now = Date()
        switch result {
        case .success(let status):
            current = .online(status, at: now)
        case .failure(let err):
            // Keep the start of the outage stable across consecutive failures.
            if case .offline(_, let since) = current {
                current = .offline(reason: err.message, since: since)
            } else {
                current = .offline(reason: err.message, since: now)
            }
        }
        onUpdate?(current)
    }

    /// Error from a single poll, with a short human-readable message.
    struct PollError: Error, Equatable {
        let message: String
    }

    /// Poll error message when nothing listens on the API port, i.e. the
    /// engine process is not running. StatusPresenter shows the Login
    /// Items hint for this one.
    static let notRunningMessage = "Engine is not running (connection refused)"

    /// Turns a URLSession completion into a decoded status or an error.
    /// Pure function; safe on any thread. Internal for unit tests.
    static func interpret(data: Data?, response: URLResponse?, error: Error?) -> Result<EngineStatus, PollError> {
        if let error = error {
            return .failure(PollError(message: describe(error)))
        }
        if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
            return .failure(PollError(message: "Engine API returned HTTP \(http.statusCode)"))
        }
        guard let data = data, !data.isEmpty else {
            return .failure(PollError(message: "Empty response from engine API"))
        }
        return decodeStatus(data)
    }

    /// Decodes a status JSON body. Internal for unit tests.
    static func decodeStatus(_ data: Data) -> Result<EngineStatus, PollError> {
        do {
            return .success(try JSONDecoder().decode(EngineStatus.self, from: data))
        } catch {
            return .failure(PollError(message: "Unexpected response from engine API"))
        }
    }

    private static func describe(_ error: Error) -> String {
        if let urlError = error as? URLError {
            switch urlError.code {
            case .cannotConnectToHost, .networkConnectionLost, .cannotFindHost:
                return notRunningMessage
            case .timedOut:
                return "Engine did not answer in time"
            case .cancelled:
                return "Request cancelled"
            default:
                return "Engine API error: \(urlError.localizedDescription)"
            }
        }
        return "Engine API error: \(error.localizedDescription)"
    }
}
