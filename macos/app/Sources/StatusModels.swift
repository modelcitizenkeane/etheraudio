// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Codable models for `GET /api/v1/status` (docs/SPEC.md section 7).
//
// Field names match the engine's JSON exactly (snake_case, mapped through
// explicit CodingKeys). Decoding is deliberately lenient: a missing or
// mistyped field falls back to a neutral default instead of failing the whole
// response, so an engine that is slightly newer or older than this app still
// produces a useful menu. Numbers are accepted as JSON integers or floats.

import Foundation

// MARK: - Lenient decoding helpers

extension KeyedDecodingContainer {
    /// Decodes `key` as `T`, returning `fallback` when the key is missing,
    /// null, or has an unexpected type.
    func lenient<T: Decodable>(_ type: T.Type, _ key: Key, _ fallback: T) -> T {
        (try? decodeIfPresent(T.self, forKey: key)) ?? fallback
    }

    /// Decodes `key` as an optional `T`; missing, null or mistyped yields nil.
    func lenientOptional<T: Decodable>(_ type: T.Type, _ key: Key) -> T? {
        try? decodeIfPresent(T.self, forKey: key)
    }

    /// Decodes a non-negative counter that the engine may encode as an
    /// integer or (unexpectedly) as a float.
    func counter(_ key: Key) -> UInt64 {
        if let v = try? decodeIfPresent(UInt64.self, forKey: key) {
            return v
        }
        if let d = try? decodeIfPresent(Double.self, forKey: key), d.isFinite, d >= 0 {
            return d >= Double(UInt64.max) ? UInt64.max : UInt64(d)
        }
        return 0
    }

    /// Decodes a signed integer that may be encoded as a float.
    func integer(_ key: Key, _ fallback: Int = 0) -> Int {
        if let v = try? decodeIfPresent(Int.self, forKey: key) {
            return v
        }
        if let d = try? decodeIfPresent(Double.self, forKey: key), d.isFinite,
           d > Double(Int.min), d < Double(Int.max) {
            return Int(d)
        }
        return fallback
    }

    /// Decodes an array, returning an empty array on any error.
    func list<T: Decodable>(_ type: T.Type, _ key: Key) -> [T] {
        (try? decodeIfPresent([T].self, forKey: key)) ?? []
    }
}

// MARK: - Engine state

/// `engine_state` from the status response. The shared-memory header encodes
/// it as 0 stopped, 1 running free-run clock, 2 running PTP-locked
/// (SPEC section 3); the API may report the number or a descriptive string,
/// so both are accepted.
enum EngineState: Codable, Equatable {
    case stopped
    case freeRun
    case ptpLocked
    case other(String)

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let n = try? container.decode(Int.self) {
            switch n {
            case 0: self = .stopped
            case 1: self = .freeRun
            case 2: self = .ptpLocked
            default: self = .other(String(n))
            }
            return
        }
        let s = try container.decode(String.self)
        self = EngineState(string: s)
    }

    /// Maps the string spellings an engine might reasonably use.
    init(string: String) {
        switch string.lowercased().replacingOccurrences(of: "-", with: "_") {
        case "stopped", "stop", "idle", "0":
            self = .stopped
        case "running", "freerun", "free_run", "running_freerun", "running_free_run", "1":
            self = .freeRun
        case "locked", "ptp_locked", "running_locked", "running_ptp_locked", "2":
            self = .ptpLocked
        default:
            self = .other(string)
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .stopped: try container.encode(0)
        case .freeRun: try container.encode(1)
        case .ptpLocked: try container.encode(2)
        case .other(let s): try container.encode(s)
        }
    }

    /// True when the engine reports that it is running (either clock mode).
    var isRunning: Bool {
        switch self {
        case .freeRun, .ptpLocked: return true
        case .stopped: return false
        case .other(let s): return s.lowercased().contains("run")
        }
    }
}

// MARK: - Status response

/// Root object of `GET /api/v1/status`.
struct EngineStatus: Codable, Equatable {
    var version: String
    var hostname: String
    var interface: String
    /// Why the engine is not using the configured interface (loopback
    /// fallback, configured interface missing or not yet in use); nil when
    /// fine or when an older engine does not send it (SPEC section 7).
    var interfaceError: String?
    var ip: String
    var engineState: EngineState
    var sampleRate: Int
    var channelsPlay: Int
    var channelsRec: Int
    var uptimeS: Double
    var clock: ClockStatus
    var driver: DriverStatus
    var tx: [TxStreamStatus]
    var rx: [RxStreamStatus]

    enum CodingKeys: String, CodingKey {
        case version
        case hostname
        case interface
        case interfaceError = "interface_error"
        case ip
        case engineState = "engine_state"
        case sampleRate = "sample_rate"
        case channelsPlay = "channels_play"
        case channelsRec = "channels_rec"
        case uptimeS = "uptime_s"
        case clock
        case driver
        case tx
        case rx
    }

    init(version: String, hostname: String, interface: String, ip: String,
         engineState: EngineState, sampleRate: Int, channelsPlay: Int, channelsRec: Int,
         uptimeS: Double, clock: ClockStatus, driver: DriverStatus,
         tx: [TxStreamStatus], rx: [RxStreamStatus], interfaceError: String? = nil) {
        self.version = version
        self.hostname = hostname
        self.interface = interface
        self.interfaceError = interfaceError
        self.ip = ip
        self.engineState = engineState
        self.sampleRate = sampleRate
        self.channelsPlay = channelsPlay
        self.channelsRec = channelsRec
        self.uptimeS = uptimeS
        self.clock = clock
        self.driver = driver
        self.tx = tx
        self.rx = rx
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = c.lenient(String.self, .version, "")
        hostname = c.lenient(String.self, .hostname, "")
        interface = c.lenient(String.self, .interface, "")
        interfaceError = c.lenientOptional(String.self, .interfaceError)
        ip = c.lenient(String.self, .ip, "")
        engineState = c.lenient(EngineState.self, .engineState, .other("unknown"))
        sampleRate = c.integer(.sampleRate)
        channelsPlay = c.integer(.channelsPlay)
        channelsRec = c.integer(.channelsRec)
        uptimeS = c.lenient(Double.self, .uptimeS, 0)
        clock = c.lenient(ClockStatus.self, .clock, ClockStatus())
        driver = c.lenient(DriverStatus.self, .driver, DriverStatus())
        tx = c.list(TxStreamStatus.self, .tx)
        rx = c.list(RxStreamStatus.self, .rx)
    }
}

/// `clock` object: PTP follower/leader state.
struct ClockStatus: Codable, Equatable {
    /// Configured mode: "follower", "auto" or "leader".
    var mode: String = ""
    /// Current role: "follower", "leader" or "freerun".
    var role: String = ""
    var locked: Bool = false
    /// Grandmaster clock identity, e.g. "00-1D-C1-FF-FE-12-34-56"; may be null.
    var gmIdentity: String?
    var offsetNs: Double?
    var meanPathDelayNs: Double?
    var epoch: Int = 0

    enum CodingKeys: String, CodingKey {
        case mode
        case role
        case locked
        case gmIdentity = "gm_identity"
        case offsetNs = "offset_ns"
        case meanPathDelayNs = "mean_path_delay_ns"
        case epoch
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mode = c.lenient(String.self, .mode, "")
        role = c.lenient(String.self, .role, "")
        locked = c.lenient(Bool.self, .locked, false)
        gmIdentity = c.lenientOptional(String.self, .gmIdentity)
        offsetNs = c.lenientOptional(Double.self, .offsetNs)
        meanPathDelayNs = c.lenientOptional(Double.self, .meanPathDelayNs)
        epoch = c.integer(.epoch)
    }
}

/// `driver` object: whether the HAL plug-in has mapped shared memory and is
/// running IO.
struct DriverStatus: Codable, Equatable {
    var connected: Bool = false
    var ioRunning: Bool = false

    enum CodingKeys: String, CodingKey {
        case connected
        case ioRunning = "io_running"
    }

    init() {}

    init(connected: Bool, ioRunning: Bool) {
        self.connected = connected
        self.ioRunning = ioRunning
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        connected = c.lenient(Bool.self, .connected, false)
        ioRunning = c.lenient(Bool.self, .ioRunning, false)
    }
}

/// One entry of the `tx` array.
struct TxStreamStatus: Codable, Equatable {
    var id: String = ""
    var name: String = ""
    var enabled: Bool = false
    /// Why the stream is configured but not running (its socket could not
    /// be created, SPEC section 7); nil when fine or from older engines.
    var error: String?
    var dest: String = ""
    var port: Int = 0
    var channels: Int = 0
    var firstChannel: Int = 0
    var packets: UInt64 = 0
    var bytes: UInt64 = 0
    var underruns: UInt64 = 0

    enum CodingKeys: String, CodingKey {
        case id, name, enabled, error, dest, port, channels
        case firstChannel = "first_channel"
        case packets, bytes, underruns
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(String.self, .id, "")
        name = c.lenient(String.self, .name, "")
        enabled = c.lenient(Bool.self, .enabled, false)
        error = c.lenientOptional(String.self, .error)
        dest = c.lenient(String.self, .dest, "")
        port = c.integer(.port)
        channels = c.integer(.channels)
        firstChannel = c.integer(.firstChannel)
        packets = c.counter(.packets)
        bytes = c.counter(.bytes)
        underruns = c.counter(.underruns)
    }
}

/// One entry of the `rx` array.
struct RxStreamStatus: Codable, Equatable {
    var id: String = ""
    var name: String = ""
    var enabled: Bool = false
    /// Why the stream is configured but not running (SPEC section 7).
    var error: String?
    var firstChannel: Int = 0
    var channels: Int = 0
    var source: String = ""
    var packets: UInt64 = 0
    var lost: UInt64 = 0
    var late: UInt64 = 0
    var early: UInt64 = 0
    var malformed: UInt64 = 0
    var receiving: Bool = false

    enum CodingKeys: String, CodingKey {
        case id, name, enabled, error
        case firstChannel = "first_channel"
        case channels, source, packets, lost, late, early, malformed, receiving
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(String.self, .id, "")
        name = c.lenient(String.self, .name, "")
        enabled = c.lenient(Bool.self, .enabled, false)
        error = c.lenientOptional(String.self, .error)
        firstChannel = c.integer(.firstChannel)
        channels = c.integer(.channels)
        source = c.lenient(String.self, .source, "")
        packets = c.counter(.packets)
        lost = c.counter(.lost)
        late = c.counter(.late)
        early = c.counter(.early)
        malformed = c.counter(.malformed)
        receiving = c.lenient(Bool.self, .receiving, false)
    }
}
