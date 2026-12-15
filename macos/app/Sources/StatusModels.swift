// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Codable models for `GET /api/v1/status` (docs/SPEC.md section 7.8).
//
// Field names match the engine's JSON exactly (snake_case, mapped through
// explicit CodingKeys). Decoding is deliberately lenient: a missing or
// mistyped field falls back to a neutral default instead of failing the whole
// response, so an engine that is slightly newer or older than this app still
// produces a useful menu. Numbers are accepted as JSON integers or floats.
// A 0.0.1 status (no device, latency, routes or lock fields; `first_channel`
// on streams) still decodes: the new fields are then nil or empty and the
// menu leaves out the lines that need them.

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

    /// Decodes a number (integer or float) as a Double; nil when missing,
    /// null, mistyped or not finite.
    func number(_ key: Key) -> Double? {
        guard let d = try? decodeIfPresent(Double.self, forKey: key), d.isFinite else { return nil }
        return d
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

/// Root object of `GET /api/v1/status` (SPEC 7.8).
struct EngineStatus: Codable, Equatable {
    var version: String
    var hostname: String
    /// "Name of this Mac on the network" (0.0.2); empty from 0.0.1 engines.
    var deviceName: String = ""
    var nodeId: String = ""
    /// Set while another Mac announces this Mac's node id (cloned disk).
    var nodeIdConflict: NodeIdConflict?
    var interface: String
    /// Why the engine is not using the configured interface (loopback
    /// fallback, configured interface missing or not yet in use); nil when
    /// fine or when an older engine does not send it (SPEC section 7).
    var interfaceError: String?
    var interfaceWireless: Bool = false
    var ip: String
    var engineState: EngineState
    var sampleRate: Int
    /// Channel counts of the running shared-memory region.
    var channelsPlay: Int
    var channelsRec: Int
    /// Saved counts; differ from the running ones while a restart is
    /// pending. Nil from 0.0.1 engines.
    var channelsConfigured: ChannelCounts?
    var restartPending: Bool = false
    /// Receive buffer in ms; nil from 0.0.1 engines.
    var rxLatencyMs: Double?
    /// "Delay at the receiving device" in ms; nil from 0.0.1 engines.
    var playoutLatencyMs: Double?
    /// Latencies the device reports to Core Audio; nil from 0.0.1 engines.
    var latency: LatencyFrames?
    var routingLocked: Bool = false
    var configRevision: String = ""
    var uptimeS: Double
    var clock: ClockStatus
    var driver: DriverStatus
    var txBandwidthMbps: Double?
    var tx: [TxStreamStatus]
    var rx: [RxStreamStatus]
    /// Route counts by state; nil from 0.0.1 engines.
    var routes: RouteCounts?
    /// The network check summary (SPEC 7.8 `network_check`, 0.0.2-alpha.5);
    /// nil from older engines.
    var networkCheck: NetworkCheckStatus?

    enum CodingKeys: String, CodingKey {
        case version
        case hostname
        case deviceName = "device_name"
        case nodeId = "node_id"
        case nodeIdConflict = "node_id_conflict"
        case interface
        case interfaceError = "interface_error"
        case interfaceWireless = "interface_wireless"
        case ip
        case engineState = "engine_state"
        case sampleRate = "sample_rate"
        case channelsPlay = "channels_play"
        case channelsRec = "channels_rec"
        case channelsConfigured = "channels_configured"
        case restartPending = "restart_pending"
        case rxLatencyMs = "rx_latency_ms"
        case playoutLatencyMs = "playout_latency_ms"
        case latency
        case routingLocked = "routing_locked"
        case configRevision = "config_revision"
        case uptimeS = "uptime_s"
        case clock
        case driver
        case txBandwidthMbps = "tx_bandwidth_mbps"
        case tx
        case rx
        case routes
        case networkCheck = "network_check"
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
        deviceName = c.lenient(String.self, .deviceName, "")
        nodeId = c.lenient(String.self, .nodeId, "")
        nodeIdConflict = c.lenientOptional(NodeIdConflict.self, .nodeIdConflict)
        interface = c.lenient(String.self, .interface, "")
        interfaceError = c.lenientOptional(String.self, .interfaceError)
        interfaceWireless = c.lenient(Bool.self, .interfaceWireless, false)
        ip = c.lenient(String.self, .ip, "")
        engineState = c.lenient(EngineState.self, .engineState, .other("unknown"))
        sampleRate = c.integer(.sampleRate)
        channelsPlay = c.integer(.channelsPlay)
        channelsRec = c.integer(.channelsRec)
        channelsConfigured = c.lenientOptional(ChannelCounts.self, .channelsConfigured)
        restartPending = c.lenient(Bool.self, .restartPending, false)
        rxLatencyMs = c.number(.rxLatencyMs)
        playoutLatencyMs = c.number(.playoutLatencyMs)
        latency = c.lenientOptional(LatencyFrames.self, .latency)
        routingLocked = c.lenient(Bool.self, .routingLocked, false)
        configRevision = c.lenient(String.self, .configRevision, "")
        uptimeS = c.lenient(Double.self, .uptimeS, 0)
        clock = c.lenient(ClockStatus.self, .clock, ClockStatus())
        driver = c.lenient(DriverStatus.self, .driver, DriverStatus())
        txBandwidthMbps = c.number(.txBandwidthMbps)
        tx = c.list(TxStreamStatus.self, .tx)
        rx = c.list(RxStreamStatus.self, .rx)
        routes = c.lenientOptional(RouteCounts.self, .routes)
        networkCheck = c.lenientOptional(NetworkCheckStatus.self, .networkCheck)
    }

    /// The counts the device has or is about to get: the saved counts while
    /// a restart is pending (or whenever the engine sends them), else the
    /// running region's counts (0.0.1 engines).
    var configuredCounts: ChannelCounts {
        if let c = channelsConfigured, c.outputs > 0, c.inputs > 0 { return c }
        return ChannelCounts(outputs: channelsPlay, inputs: channelsRec)
    }
}

/// `node_id_conflict`: another Mac announces this Mac's EtherAudio identity.
struct NodeIdConflict: Codable, Equatable {
    var otherIp: String = ""
    var otherName: String = ""

    enum CodingKeys: String, CodingKey {
        case otherIp = "other_ip"
        case otherName = "other_name"
    }

    init() {}

    init(otherIp: String, otherName: String) {
        self.otherIp = otherIp
        self.otherName = otherName
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        otherIp = c.lenient(String.self, .otherIp, "")
        otherName = c.lenient(String.self, .otherName, "")
    }
}

/// `{ "outputs": P, "inputs": R }` (`channels_configured`, device JSON).
struct ChannelCounts: Codable, Equatable {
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
}

/// `latency` object of the status: what the device reports to Core Audio,
/// in frames at 48 kHz (SPEC 3.4).
struct LatencyFrames: Codable, Equatable {
    var inputFrames: Int = 0
    var outputFrames: Int = 0
    var safetyOffsetFrames: Int = 0

    enum CodingKeys: String, CodingKey {
        case inputFrames = "input_frames"
        case outputFrames = "output_frames"
        case safetyOffsetFrames = "safety_offset_frames"
    }

    init(inputFrames: Int, outputFrames: Int, safetyOffsetFrames: Int) {
        self.inputFrames = inputFrames
        self.outputFrames = outputFrames
        self.safetyOffsetFrames = safetyOffsetFrames
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inputFrames = c.integer(.inputFrames)
        outputFrames = c.integer(.outputFrames)
        safetyOffsetFrames = c.integer(.safetyOffsetFrames)
    }

    /// What apps add before their own buffer, in ms: (latency + safety
    /// offset) / 48 (SPEC 7.8 `input_ms`/`output_ms`).
    var inputMs: Double { Double(inputFrames + safetyOffsetFrames) / 48.0 }
    var outputMs: Double { Double(outputFrames + safetyOffsetFrames) / 48.0 }
}

/// `network_check` object (SPEC 7.8, 7.9, 0.0.2-alpha.5): the engine's
/// network check summary. `warnings` holds at most 3 plain-words sentences
/// (title and fix), worst first; empty while all is well or while the first
/// check is still running (`state` "starting").
struct NetworkCheckStatus: Codable, Equatable {
    /// "checked" or "starting".
    var state: String = ""
    var warnings: [String] = []
    /// Worst finding: "ok", "info", "warn" or "bad"; nil before the first check.
    var worst: String?
    /// Markings profile ("aes67", "dante", "dante_cs7"), querier state
    /// ("querier", "other_querier", "listening", "off") and refresh state.
    var qos: String?
    var querier: String?
    var refresh: String?

    enum CodingKeys: String, CodingKey {
        case state, warnings, worst, qos, querier, refresh
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        state = c.lenient(String.self, .state, "")
        // One non-string entry must not drop the others.
        warnings = (try? c.decode([LenientString].self, forKey: .warnings))?.compactMap { $0.value } ?? []
        worst = c.lenientOptional(String.self, .worst)
        qos = c.lenientOptional(String.self, .qos)
        querier = c.lenientOptional(String.self, .querier)
        refresh = c.lenientOptional(String.self, .refresh)
    }
}

/// A list entry that is a string, or nil for anything else.
struct LenientString: Decodable {
    var value: String?
    init(from decoder: Decoder) throws {
        value = try? decoder.singleValueContainer().decode(String.self)
    }
}

/// `routes` object: number of routes per state (SPEC 7.6, 7.8).
struct RouteCounts: Codable, Equatable {
    var total: Int = 0
    var receiving: Int = 0
    var outOfTime: Int = 0
    var connecting: Int = 0
    var noAudio: Int = 0
    var waiting: Int = 0
    var error: Int = 0

    enum CodingKeys: String, CodingKey {
        case total, receiving
        case outOfTime = "out_of_time"
        case connecting
        case noAudio = "no_audio"
        case waiting, error
    }

    init() {}

    init(total: Int, receiving: Int, outOfTime: Int = 0, connecting: Int = 0,
         noAudio: Int = 0, waiting: Int = 0, error: Int = 0) {
        self.total = total
        self.receiving = receiving
        self.outOfTime = outOfTime
        self.connecting = connecting
        self.noAudio = noAudio
        self.waiting = waiting
        self.error = error
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        total = c.integer(.total)
        receiving = c.integer(.receiving)
        outOfTime = c.integer(.outOfTime)
        connecting = c.integer(.connecting)
        noAudio = c.integer(.noAudio)
        waiting = c.integer(.waiting)
        error = c.integer(.error)
    }
}

/// `clock` object: PTP follower/leader state.
struct ClockStatus: Codable, Equatable {
    /// Configured mode: "follower", "auto" or "leader".
    var mode: String = ""
    /// Current role: "follower", "leader" or "freerun".
    var role: String = ""
    var locked: Bool = false
    /// Role and lock in more detail (SPEC 7.8 `clock.lock_state`,
    /// 0.0.2-alpha.6): "freerun", "leader", "acquiring", "locked",
    /// "locked_without_delay" or "holdover". Empty from older engines.
    var lockState: String = ""
    /// Grandmaster clock identity, e.g. "00-1D-C1-FF-FE-12-34-56"; may be null.
    var gmIdentity: String?
    var offsetNs: Double?
    var meanPathDelayNs: Double?
    var epoch: Int = 0
    /// False when PTP is off (the clock ports could not be opened, or
    /// `--no-ptp`). Nil from 0.0.2-alpha.2 and earlier engines, which left it out.
    var ptpEnabled: Bool?
    /// Plain-language clock warnings (SPEC 7.8 `clock.warnings`, 0.0.2-alpha.5):
    /// PTP off and why, another clock leader, the leader stopped, no delay
    /// measurement. Empty when all is well and from older engines.
    var warnings: [String] = []

    enum CodingKeys: String, CodingKey {
        case mode
        case role
        case locked
        case lockState = "lock_state"
        case gmIdentity = "gm_identity"
        case offsetNs = "offset_ns"
        case meanPathDelayNs = "mean_path_delay_ns"
        case epoch
        case ptpEnabled = "ptp_enabled"
        case warnings
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        mode = c.lenient(String.self, .mode, "")
        role = c.lenient(String.self, .role, "")
        locked = c.lenient(Bool.self, .locked, false)
        lockState = c.lenient(String.self, .lockState, "")
        gmIdentity = c.lenientOptional(String.self, .gmIdentity)
        offsetNs = c.lenientOptional(Double.self, .offsetNs)
        meanPathDelayNs = c.lenientOptional(Double.self, .meanPathDelayNs)
        epoch = c.integer(.epoch)
        ptpEnabled = c.lenientOptional(Bool.self, .ptpEnabled)
        warnings = c.lenient([String].self, .warnings, [])
    }
}

/// `driver` object: whether the HAL plug-in has mapped shared memory and is
/// running IO, and (0.0.2) what the Core Audio device currently has.
struct DriverStatus: Codable, Equatable {
    var connected: Bool = false
    var ioRunning: Bool = false
    /// Counts and latencies the Core Audio device currently has (0 = the
    /// driver has not reported yet, or a 0.0.1 engine).
    var channelsPlay: Int = 0
    var channelsRec: Int = 0
    var recLatencyFrames: Int = 0
    var playLatencyFrames: Int = 0
    /// A configuration change is wanted or in progress.
    var updating: Bool = false
    /// The device matches the engine's settings. Nil from 0.0.1 engines
    /// (treated as in sync: they had nothing to sync).
    var inSync: Bool?

    enum CodingKeys: String, CodingKey {
        case connected
        case ioRunning = "io_running"
        case channelsPlay = "channels_play"
        case channelsRec = "channels_rec"
        case recLatencyFrames = "rec_latency_frames"
        case playLatencyFrames = "play_latency_frames"
        case updating
        case inSync = "in_sync"
    }

    init() {}

    init(connected: Bool, ioRunning: Bool, inSync: Bool? = nil) {
        self.connected = connected
        self.ioRunning = ioRunning
        self.inSync = inSync
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        connected = c.lenient(Bool.self, .connected, false)
        ioRunning = c.lenient(Bool.self, .ioRunning, false)
        channelsPlay = c.integer(.channelsPlay)
        channelsRec = c.integer(.channelsRec)
        recLatencyFrames = c.integer(.recLatencyFrames)
        playLatencyFrames = c.integer(.playLatencyFrames)
        updating = c.lenient(Bool.self, .updating, false)
        inSync = c.lenientOptional(Bool.self, .inSync)
    }
}

/// One entry of the `tx` array: one network stream (part) of a send.
struct TxStreamStatus: Codable, Equatable {
    var id: String = ""
    /// Id of the send this stream belongs to (0.0.2).
    var send: String = ""
    var part: Int = 0
    var name: String = ""
    var enabled: Bool = false
    /// Why the stream is configured but not running (its socket could not
    /// be created, SPEC section 7); nil when fine or from older engines.
    var error: String?
    var warning: String?
    var dest: String = ""
    var port: Int = 0
    var channels: Int = 0
    /// 0.0.1 only (contiguous output ranges); 0 when absent.
    var firstChannel: Int = 0
    /// Device output per stream channel; nil for an empty (silent) place.
    var outputs: [Int?] = []
    var bandwidthMbps: Double?
    var packets: UInt64 = 0
    var bytes: UInt64 = 0
    var underruns: UInt64 = 0
    var startSilence: UInt64 = 0
    var skipped: UInt64 = 0
    var sendErrors: UInt64 = 0

    enum CodingKeys: String, CodingKey {
        case id, send, part, name, enabled, error, warning, dest, port, channels
        case firstChannel = "first_channel"
        case outputs
        case bandwidthMbps = "bandwidth_mbps"
        case packets, bytes, underruns
        case startSilence = "start_silence"
        case skipped
        case sendErrors = "send_errors"
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(String.self, .id, "")
        send = c.lenient(String.self, .send, "")
        part = c.integer(.part)
        name = c.lenient(String.self, .name, "")
        enabled = c.lenient(Bool.self, .enabled, false)
        error = c.lenientOptional(String.self, .error)
        warning = c.lenientOptional(String.self, .warning)
        dest = c.lenient(String.self, .dest, "")
        port = c.integer(.port)
        channels = c.integer(.channels)
        firstChannel = c.integer(.firstChannel)
        outputs = c.list(Int?.self, .outputs)
        bandwidthMbps = c.number(.bandwidthMbps)
        packets = c.counter(.packets)
        bytes = c.counter(.bytes)
        underruns = c.counter(.underruns)
        startSilence = c.counter(.startSilence)
        skipped = c.counter(.skipped)
        sendErrors = c.counter(.sendErrors)
    }
}

/// One entry of the `rx` array: in 0.0.2 one subscription (one network
/// stream that carries at least one routed channel).
struct RxStreamStatus: Codable, Equatable {
    var id: String = ""
    var name: String = ""
    var enabled: Bool = false
    /// Why the stream is configured but not running (SPEC section 7).
    var error: String?
    var warning: String?
    /// 0.0.1 only; 0 when absent.
    var firstChannel: Int = 0
    var channels: Int = 0
    /// 0.0.2: the source key; 0.0.1: the "address:port" text.
    var source: String = ""
    var part: Int = 0
    /// Made from a stored SDP while the source is not announced.
    var stale: Bool = false
    /// Device inputs this stream feeds (1-based).
    var inputs: [Int] = []
    var dest: String = ""
    var port: Int = 0
    var originIp: String = ""
    /// Route state of the subscription ("receiving", "out_of_time", ...).
    var state: String = ""
    var packets: UInt64 = 0
    var written: UInt64 = 0
    var lost: UInt64 = 0
    var late: UInt64 = 0
    var early: UInt64 = 0
    var malformed: UInt64 = 0
    var foreign: UInt64 = 0
    var relocks: UInt64 = 0
    var receiving: Bool = false

    enum CodingKeys: String, CodingKey {
        case id, name, enabled, error, warning
        case firstChannel = "first_channel"
        case channels, source, part, stale, inputs, dest, port
        case originIp = "origin_ip"
        case state, packets, written, lost, late, early, malformed, foreign, relocks, receiving
    }

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = c.lenient(String.self, .id, "")
        name = c.lenient(String.self, .name, "")
        enabled = c.lenient(Bool.self, .enabled, false)
        error = c.lenientOptional(String.self, .error)
        warning = c.lenientOptional(String.self, .warning)
        firstChannel = c.integer(.firstChannel)
        channels = c.integer(.channels)
        source = c.lenient(String.self, .source, "")
        part = c.integer(.part)
        stale = c.lenient(Bool.self, .stale, false)
        inputs = c.list(Int.self, .inputs)
        dest = c.lenient(String.self, .dest, "")
        port = c.integer(.port)
        originIp = c.lenient(String.self, .originIp, "")
        state = c.lenient(String.self, .state, "")
        packets = c.counter(.packets)
        written = c.counter(.written)
        lost = c.counter(.lost)
        late = c.counter(.late)
        early = c.counter(.early)
        malformed = c.counter(.malformed)
        foreign = c.counter(.foreign)
        relocks = c.counter(.relocks)
        receiving = c.lenient(Bool.self, .receiving, false)
    }
}
