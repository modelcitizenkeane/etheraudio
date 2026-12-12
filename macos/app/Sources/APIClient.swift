// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Calls the engine's local HTTP API for the menu actions (docs/SPEC.md
// sections 7.8 and 10): lock, presets, device channels and receive buffer.
//
// Every request carries `Content-Type: application/json` and no `Origin`
// (the engine refuses foreign origins and bodies of other types). Errors
// from the engine (`{ "error": "..." }`) are passed on verbatim so the app
// can show them in an alert, 423 (routing locked) included.
//
// Threading: `send` may be called from any thread; the completion runs on
// the main queue. Request building and response interpretation are pure
// static functions, unit tested on Linux.

import Foundation

#if canImport(FoundationNetworking)
import FoundationNetworking // Linux (unit tests only).
#endif

/// The outcome of one API call.
struct APIResponse: Equatable {
    /// HTTP status, or 0 when the engine could not be reached.
    var status: Int
    /// Response body (may be empty).
    var body: Data
    /// A message for the user when the call failed: the engine's `error`
    /// text verbatim, else a plain description. Nil on success.
    var errorMessage: String?

    var isSuccess: Bool { (200..<300).contains(status) }

    /// Decodes the body as `T`; nil when it does not decode.
    func decode<T: Decodable>(_ type: T.Type) -> T? {
        guard !body.isEmpty else { return nil }
        return try? JSONDecoder().decode(T.self, from: body)
    }
}

/// HTTP methods the app uses.
enum HTTPMethod: String {
    case get = "GET"
    case put = "PUT"
    case post = "POST"
}

final class APIClient: @unchecked Sendable {
    let baseURL: URL
    private let session: URLSession

    init(baseURL: URL = StatusClient.defaultBaseURL, timeout: TimeInterval = 10) {
        self.baseURL = baseURL
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = timeout
        config.timeoutIntervalForResource = timeout
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        config.urlCache = nil
        config.httpCookieStorage = nil
        session = URLSession(configuration: config)
    }

    deinit {
        session.finishTasksAndInvalidate()
    }

    /// Sends a request; `completion` runs on the main queue.
    /// - Parameters:
    ///   - path: path components after `/api/v1/`, each percent-encoded
    ///     here (preset names may contain spaces and other characters).
    ///   - body: a JSON body, or nil for none.
    func send<Body: Encodable>(_ method: HTTPMethod, _ path: [String], body: Body?,
                               completion: @escaping (APIResponse) -> Void) {
        let data: Data?
        if let b = body {
            do {
                data = try JSONEncoder().encode(b)
            } catch {
                let callback = Callback(run: completion)
                DispatchQueue.main.async {
                    callback.run(APIResponse(status: 0, body: Data(),
                                             errorMessage: "Could not build the request."))
                }
                return
            }
        } else {
            data = nil
        }
        let request = Self.makeRequest(baseURL: baseURL, method: method, path: path, body: data)
        let callback = Callback(run: completion)
        let task = session.dataTask(with: request) { data, response, error in
            let result = APIClient.interpret(data: data, response: response, error: error)
            DispatchQueue.main.async {
                callback.run(result)
            }
        }
        task.resume()
    }

    /// Carries the completion across the URLSession queue to the main
    /// queue, where it is called (the only place it runs).
    private struct Callback: @unchecked Sendable {
        let run: (APIResponse) -> Void
    }

    /// A request without a body.
    func send(_ method: HTTPMethod, _ path: [String],
              completion: @escaping (APIResponse) -> Void) {
        send(method, path, body: Optional<EmptyBody>.none, completion: completion)
    }

    // MARK: - Pure helpers (unit tested)

    /// Builds the request: `{base}api/v1/{path...}`, JSON content type and
    /// accept headers, no Origin.
    static func makeRequest(baseURL: URL, method: HTTPMethod, path: [String], body: Data?) -> URLRequest {
        var text = baseURL.absoluteString
        if !text.hasSuffix("/") { text += "/" }
        text += "api/v1/" + path.map(encodePathComponent).joined(separator: "/")
        // Every component is percent-encoded, so the URL always parses.
        let url = URL(string: text) ?? baseURL
        var request = URLRequest(url: url)
        request.httpMethod = method.rawValue
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let b = body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = b
        }
        request.cachePolicy = .reloadIgnoringLocalCacheData
        return request
    }

    /// Percent-encodes one path component: everything except the RFC 3986
    /// unreserved characters (letters, digits, `-`, `.`, `_`, `~`), so `/`,
    /// `?`, `#`, `%` and spaces in a preset name stay inside the component.
    static func encodePathComponent(_ s: String) -> String {
        var out = ""
        for byte in s.utf8 {
            switch byte {
            case UInt8(ascii: "A")...UInt8(ascii: "Z"), UInt8(ascii: "a")...UInt8(ascii: "z"),
                 UInt8(ascii: "0")...UInt8(ascii: "9"), UInt8(ascii: "-"), UInt8(ascii: "."),
                 UInt8(ascii: "_"), UInt8(ascii: "~"):
                out.append(Character(UnicodeScalar(byte)))
            default:
                out += String(format: "%%%02X", byte)
            }
        }
        return out
    }

    /// Turns a URLSession completion into an `APIResponse`.
    static func interpret(data: Data?, response: URLResponse?, error: Error?) -> APIResponse {
        if let error = error {
            return APIResponse(status: 0, body: Data(), errorMessage: describe(error))
        }
        guard let http = response as? HTTPURLResponse else {
            return APIResponse(status: 0, body: data ?? Data(),
                               errorMessage: "The EtherAudio engine gave no answer.")
        }
        let body = data ?? Data()
        if (200..<300).contains(http.statusCode) {
            return APIResponse(status: http.statusCode, body: body, errorMessage: nil)
        }
        return APIResponse(status: http.statusCode, body: body,
                           errorMessage: errorText(body) ?? "The EtherAudio engine answered with error \(http.statusCode).")
    }

    /// The engine's `error` field, verbatim (bounded in length and with
    /// control characters replaced, so an alert stays readable).
    static func errorText(_ body: Data) -> String? {
        guard let e = try? JSONDecoder().decode(ErrorBody.self, from: body),
              let message = e.error else { return nil }
        var clean = String(message.unicodeScalars.map { scalar -> Character in
            CharacterSet.controlCharacters.contains(scalar) && scalar != "\n" ? " " : Character(scalar)
        })
        clean = clean.trimmingCharacters(in: .whitespacesAndNewlines)
        if clean.isEmpty { return nil }
        if clean.count > 600 { clean = String(clean.prefix(599)) + "…" }
        return clean
    }

    /// Alert text when nothing answers on the API port.
    static let notRunningMessage = "The EtherAudio engine is not running. Check that etheraudiod is allowed "
        + "under System Settings > General > Login Items > Allow in the Background."

    private static func describe(_ error: Error) -> String {
        if let urlError = error as? URLError {
            switch urlError.code {
            case .cannotConnectToHost, .networkConnectionLost, .cannotFindHost, .notConnectedToInternet:
                return notRunningMessage
            case .timedOut:
                return "The EtherAudio engine did not answer in time."
            default:
                break
            }
        }
        return "Could not reach the EtherAudio engine: \(error.localizedDescription)"
    }
}

// MARK: - Request bodies (field names as in SPEC 7.8)

struct EmptyBody: Encodable {}

/// `PUT /api/v1/lock`.
struct LockBody: Encodable, Equatable {
    var locked: Bool
}

/// `PUT /api/v1/device/channels`.
struct ChannelsBody: Encodable, Equatable {
    var outputs: Int
    var inputs: Int
    var prune: Bool?
}

/// `PUT /api/v1/device/latency`.
struct LatencyBody: Encodable, Equatable {
    var rxLatencyMs: Double?
    var playoutLatencyMs: Double?

    enum CodingKeys: String, CodingKey {
        case rxLatencyMs = "rx_latency_ms"
        case playoutLatencyMs = "playout_latency_ms"
    }
}

/// `POST /api/v1/presets`.
struct PresetSaveBody: Encodable, Equatable {
    var name: String
    var replace: Bool?
}

/// `POST /api/v1/presets/{name}/apply`.
struct PresetApplyBody: Encodable, Equatable {
    var dryRun: Bool?

    enum CodingKeys: String, CodingKey {
        case dryRun = "dry_run"
    }
}

// MARK: - Response bodies (decoded leniently)

struct ErrorBody: Decodable {
    var error: String?
}

/// `{ "locked": bool }`.
struct LockState: Decodable, Equatable {
    var locked: Bool

    init(locked: Bool) { self.locked = locked }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        locked = c.lenient(Bool.self, .locked, false)
    }

    enum CodingKeys: String, CodingKey { case locked }
}

/// One entry of `GET /api/v1/presets`.
struct PresetSummary: Decodable, Equatable {
    var name: String
    var savedUnixMs: UInt64
    var routes: Int

    enum CodingKeys: String, CodingKey {
        case name
        case savedUnixMs = "saved_unix_ms"
        case routes
    }

    init(name: String, savedUnixMs: UInt64, routes: Int) {
        self.name = name
        self.savedUnixMs = savedUnixMs
        self.routes = routes
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = c.lenient(String.self, .name, "")
        savedUnixMs = c.counter(.savedUnixMs)
        routes = c.integer(.routes)
    }
}

/// `GET /api/v1/presets`: `{ "presets": [...] }`, in the engine's order.
struct PresetList: Decodable, Equatable {
    var presets: [PresetSummary]

    init(presets: [PresetSummary]) { self.presets = presets }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        presets = c.list(PresetSummary.self, .presets).filter { !$0.name.isEmpty }
    }

    enum CodingKeys: String, CodingKey { case presets }
}

/// A route as `{ "input", "source", "channel" }`.
struct RouteRef: Decodable, Equatable {
    var input: Int
    var source: String
    var channel: Int

    init(input: Int, source: String, channel: Int) {
        self.input = input
        self.source = source
        self.channel = channel
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        input = c.integer(.input)
        source = c.lenient(String.self, .source, "")
        channel = c.integer(.channel)
    }

    enum CodingKeys: String, CodingKey { case input, source, channel }
}

/// Result of `POST /api/v1/presets/{name}/apply` (SPEC 7.5).
struct PresetApplyResult: Decodable, Equatable {
    var added: Int = 0
    var removed: Int = 0
    var replaced: Int = 0
    var unchanged: Int = 0
    var missing: [RouteRef] = []

    init(added: Int, removed: Int, replaced: Int, unchanged: Int, missing: [RouteRef]) {
        self.added = added
        self.removed = removed
        self.replaced = replaced
        self.unchanged = unchanged
        self.missing = missing
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        added = c.integer(.added)
        removed = c.integer(.removed)
        replaced = c.integer(.replaced)
        unchanged = c.integer(.unchanged)
        missing = c.list(RouteRef.self, .missing)
    }

    enum CodingKeys: String, CodingKey { case added, removed, replaced, unchanged, missing }
}

/// `conflicts` of a 409 from `PUT /api/v1/device/channels` (SPEC 7.8).
struct ChannelConflicts: Decodable, Equatable {
    struct SendOutputs: Decodable, Equatable {
        var send: String
        var outputs: [Int]

        init(send: String, outputs: [Int]) {
            self.send = send
            self.outputs = outputs
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            send = c.lenient(String.self, .send, "")
            outputs = c.list(Int.self, .outputs)
        }

        enum CodingKeys: String, CodingKey { case send, outputs }
    }

    struct NameCounts: Decodable, Equatable {
        var outputs: Int = 0
        var inputs: Int = 0

        init(outputs: Int, inputs: Int) {
            self.outputs = outputs
            self.inputs = inputs
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            outputs = c.integer(.outputs)
            inputs = c.integer(.inputs)
        }

        enum CodingKeys: String, CodingKey { case outputs, inputs }
    }

    var routes: [Int] = []
    var sendOutputs: [SendOutputs] = []
    var names = NameCounts(outputs: 0, inputs: 0)

    init(routes: [Int], sendOutputs: [SendOutputs], names: NameCounts) {
        self.routes = routes
        self.sendOutputs = sendOutputs
        self.names = names
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        routes = c.list(Int.self, .routes)
        sendOutputs = c.list(SendOutputs.self, .sendOutputs)
        names = c.lenient(NameCounts.self, .names, NameCounts(outputs: 0, inputs: 0))
    }

    enum CodingKeys: String, CodingKey {
        case routes
        case sendOutputs = "send_outputs"
        case names
    }
}

/// The body of a 409 from `PUT /api/v1/device/channels`.
struct ChannelConflictResponse: Decodable, Equatable {
    var error: String
    var conflicts: ChannelConflicts?

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        error = c.lenient(String.self, .error, "")
        conflicts = c.lenientOptional(ChannelConflicts.self, .conflicts)
    }

    enum CodingKeys: String, CodingKey { case error, conflicts }
}
