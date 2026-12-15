// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Stream runtime objects shared between the control plane (api thread)
//! and the real-time tx/rx threads, and the immutable [`StreamTable`]
//! published to them through [`crate::rcu::Rcu`] (SPEC 7).
//!
//! Real-time contract: everything the tx/rx threads touch here is either
//! immutable after construction or an atomic. Per-stream state that only
//! one real-time thread mutates (RTP sequence numbers, the receive sequence
//! tracker) lives in atomics or in an [`RtCell`] owned by that thread.

use std::cell::UnsafeCell;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use ea_core::l24::Encoding;
use ea_core::rtp::SeqTracker;
use ea_core::sdp::SdpStream;
use socket2::{SockAddr, Socket};

use crate::net;

/// Frames per transmitted packet (1 ms at 48 kHz, SPEC 5).
pub const TX_FRAMES_PER_PACKET: u64 = ea_core::shm::EA_TX_PACKET_FRAMES as u64;

/// A cell whose contents are mutated by exactly one designated thread.
///
/// Used for per-stream state owned by the rx thread. It is `Sync` so the
/// stream object can be shared, but only the owning thread may call
/// [`RtCell::get_mut`]; other threads never touch the contents.
pub struct RtCell<T>(UnsafeCell<T>);

// SAFETY: access is restricted by contract to a single owner thread (see
// get_mut); T is Send so it may be created on one thread and used on
// another.
unsafe impl<T: Send> Sync for RtCell<T> {}

impl<T> RtCell<T> {
    pub fn new(v: T) -> Self {
        RtCell(UnsafeCell::new(v))
    }

    /// Mutable access.
    ///
    /// # Safety
    /// Only the single owner thread may call this, and it must not hold two
    /// references at once.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get_mut(&self) -> &mut T {
        &mut *self.0.get()
    }
}

/// Transmit counters (atomics, written by the tx thread).
#[derive(Default)]
pub struct TxCounters {
    pub packets: AtomicU64,
    pub bytes: AtomicU64,
    /// Packets partly or wholly silent because of a real gap while a play
    /// timeline was playing (SPEC 7.7).
    pub underruns: AtomicU64,
    /// Packets partly or wholly silent only because a play timeline had
    /// not started yet (playback start, SPEC 7.7).
    pub start_silence: AtomicU64,
    /// Packets skipped because the tx thread fell behind.
    pub skipped: AtomicU64,
    /// Failed sends (`send`, or `sendto` on an unconnected socket).
    pub send_errors: AtomicU64,
    /// Packets sent one tx wake (1 ms) or more after their send instant
    /// (the tx thread was held up, or the driver wrote them late), SPEC 7.7.
    pub late_sends: AtomicU64,
}

/// A transmit socket as the tx thread uses it: connected to the stream's
/// destination, so each packet goes out with `send` instead of `sendto`
/// (no per-packet route and address lookup in the kernel). Immutable once
/// handed to a stream table.
pub struct TxSocket {
    pub socket: Socket,
    /// The destination the socket is connected to; None if `connect`
    /// failed, in which case the tx thread falls back to `sendto`.
    pub connected: Option<SocketAddrV4>,
}

impl TxSocket {
    /// Sends one packet to `dest` (the stream's destination). RT-safe: one
    /// non-blocking syscall, no allocation.
    ///
    /// A connected UDP socket reports an ICMP error (port unreachable) for
    /// an earlier packet on the next send, which then fails with
    /// `ECONNREFUSED` without sending. Unconnected sockets never report
    /// these, so that send is repeated once: the stream keeps sending as
    /// before and the counters keep their meaning.
    #[inline]
    pub fn send(&self, pkt: &[u8], dest: &SockAddr) -> io::Result<usize> {
        if self.connected.is_none() {
            return self.socket.send_to(pkt, dest);
        }
        match self.socket.send(pkt) {
            Err(e) if e.raw_os_error() == Some(libc::ECONNREFUSED) => self.socket.send(pkt),
            r => r,
        }
    }
}

/// Control-plane state of a transmit runtime's socket.
struct TxSocketState {
    /// The socket the next stream table uses. Stream tables hold their own
    /// `Arc`, so a replaced socket stays open until the last table that
    /// uses it is reclaimed (on the control plane, never on the tx thread).
    current: Arc<TxSocket>,
    /// The destination `current` was set up for (connected or not).
    dest: Option<SocketAddrV4>,
    /// `IP_MULTICAST_LOOP` as set on `current`.
    mcast_loop: bool,
    /// `IP_TOS` for `current` and every socket created later (config
    /// `network.qos`, [`crate::qos`]).
    tos: u8,
}

/// Long-lived per-stream transmit state, shared across stream tables.
pub struct TxRuntime {
    iface_ip: Ipv4Addr,
    /// Control plane only (the tx thread uses the socket in its entry).
    sock: Mutex<TxSocketState>,
    pub ssrc: u32,
    /// Next RTP sequence number (u16 in a u32; tx thread only).
    pub seq: AtomicU32,
    /// Media time of the next packet to send; 0 = not started (tx only).
    pub next_sample: AtomicU64,
    /// Clock epoch `next_sample` belongs to (tx only).
    pub epoch: AtomicU32,
    pub counters: TxCounters,
}

impl TxRuntime {
    /// Creates the runtime with a fresh (not yet connected) socket,
    /// multicast loopback off, `IP_TOS` = `tos`, and random SSRC and initial
    /// sequence number from the OS RNG (SPEC 5). [`TxRuntime::prepare`]
    /// connects it.
    pub fn new(iface_ip: Ipv4Addr, tos: u8) -> io::Result<TxRuntime> {
        let socket = net::tx_socket(iface_ip, false, tos)?;
        let mut r = [0u8; 6];
        getrandom::getrandom(&mut r).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(TxRuntime {
            iface_ip,
            sock: Mutex::new(TxSocketState {
                current: Arc::new(TxSocket {
                    socket,
                    connected: None,
                }),
                dest: None,
                mcast_loop: false,
                tos,
            }),
            ssrc: u32::from_le_bytes([r[0], r[1], r[2], r[3]]),
            seq: AtomicU32::new(u16::from_le_bytes([r[4], r[5]]) as u32),
            next_sample: AtomicU64::new(0),
            epoch: AtomicU32::new(0),
            counters: TxCounters::default(),
        })
    }

    /// The socket for a stream table entry sending to `dest`, connected to
    /// it, with `IP_MULTICAST_LOOP` = `mcast_loop`. Control plane only.
    ///
    /// - Same destination as before: the same socket; only the loopback
    ///   option is changed if needed (safe while the tx thread sends).
    /// - New destination: the socket is connected in place if no stream
    ///   table holds it yet; otherwise a new socket is created and
    ///   connected, because re-connecting a socket the tx thread may be
    ///   using would let it send to the wrong place, and on macOS
    ///   re-connecting a UDP socket also drops its bound local address.
    ///   SSRC, sequence numbers and counters stay (they live here).
    ///
    /// If `connect` fails the socket is used unconnected (`sendto`, as in
    /// 0.0.1) and a warning is logged. Errors only if a needed new socket
    /// cannot be created; the caller then leaves the stream out of the
    /// table and reports the error.
    pub fn prepare(&self, dest: SocketAddrV4, mcast_loop: bool) -> io::Result<Arc<TxSocket>> {
        let mut guard = self.sock.lock().unwrap_or_else(|e| e.into_inner());
        let st = &mut *guard;
        if st.dest != Some(dest) {
            let connect = |s: &Socket| match net::connect_tx(s, dest) {
                Ok(()) => Some(dest),
                Err(e) => {
                    log::warn!(
                        "transmit socket to {dest}: connect failed ({e}); sending without it"
                    );
                    None
                }
            };
            if let Some(fresh) = Arc::get_mut(&mut st.current) {
                // No stream table holds it, so the tx thread cannot be
                // using it. Only a never-connected socket is connected in
                // place (see above).
                if fresh.connected.is_none() {
                    fresh.connected = connect(&fresh.socket);
                    st.dest = Some(dest);
                }
            }
            if st.dest != Some(dest) {
                let socket = net::tx_socket(self.iface_ip, mcast_loop, st.tos)?;
                let connected = connect(&socket);
                st.current = Arc::new(TxSocket { socket, connected });
                st.dest = Some(dest);
                st.mcast_loop = mcast_loop;
            }
        }
        if st.mcast_loop != mcast_loop {
            match net::set_multicast_loop(&st.current.socket, mcast_loop) {
                Ok(()) => st.mcast_loop = mcast_loop,
                Err(e) => log::warn!("transmit socket to {dest}: IP_MULTICAST_LOOP: {e}"),
            }
        }
        Ok(Arc::clone(&st.current))
    }

    /// Changes `IP_TOS` (config `network.qos`) on the current socket, in
    /// place (safe while the tx thread sends on it), and for every socket
    /// created later. A socket an older stream table still holds keeps the
    /// old marking until that table is reclaimed (milliseconds). Control
    /// plane only; a failure is logged.
    pub fn set_tos(&self, tos: u8) {
        let mut st = self.sock.lock().unwrap_or_else(|e| e.into_inner());
        st.tos = tos;
        if let Err(e) = net::set_tos(&st.current.socket, tos) {
            log::warn!("transmit socket: IP_TOS {tos:#04x}: {e}");
        }
    }

    /// `IP_TOS` as set on the current socket (getsockopt), for the API.
    /// The socket's setting, not proof of what reaches the wire.
    pub fn socket_tos(&self) -> Option<u8> {
        let st = self.sock.lock().unwrap_or_else(|e| e.into_inner());
        net::tos(&st.current.socket).ok()
    }

    /// `IP_MULTICAST_LOOP` as last set by [`TxRuntime::prepare`].
    #[cfg(test)]
    pub fn multicast_loop(&self) -> bool {
        self.sock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .mcast_loop
    }
}

/// One enabled transmit stream (send part) in the RT table (SPEC 7.3).
pub struct TxEntry {
    /// Reused by stream id: SSRC and sequence continue across edits.
    pub rt: Arc<TxRuntime>,
    /// The socket, connected to `dest` (see [`TxRuntime::prepare`]).
    pub sock: Arc<TxSocket>,
    pub dest: SockAddr,
    /// 1..=8.
    pub channels: usize,
    /// Play ring channel (0-based) per stream channel; −1 = silent.
    pub slots: [i16; 8],
}

impl TxEntry {
    /// The slots in use (`channels` entries).
    #[inline]
    pub fn active_slots(&self) -> &[i16] {
        &self.slots[..self.channels.min(8)]
    }
}

/// Receive counters (atomics, written by the rx thread).
#[derive(Default)]
pub struct RxCounters {
    pub packets: AtomicU64,
    pub bytes: AtomicU64,
    pub lost: AtomicU64,
    pub late: AtomicU64,
    pub early: AtomicU64,
    pub malformed: AtomicU64,
    /// Packets from another sender address or SSRC (SPEC 5).
    pub foreign: AtomicU64,
    /// SSRC re-locks (a sender restarted).
    pub relocks: AtomicU64,
    /// Packets written into the rec ring.
    pub written: AtomicU64,
    /// Host ns of the last accepted packet (0 = never).
    pub last_rx_host_ns: AtomicU64,
    /// Host ns of the last packet written into the rec ring (0 = never).
    pub last_written_host_ns: AtomicU64,
}

/// Parameters that define a receive socket and decoder. Two configs with
/// equal params can share one runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct RxParams {
    pub port: u16,
    /// Multicast group to join and to require as destination (None for
    /// unicast).
    pub group: Option<Ipv4Addr>,
    /// Source address of the SDP source-filter (source-specific join).
    pub source: Option<Ipv4Addr>,
    pub encoding: Encoding,
    pub channels: usize,
    pub payload_type: u8,
    /// RTP timestamp offset (`a=mediaclk:direct=<offset>`).
    pub ts_offset: u32,
    /// Frames per packet from the SDP (`a=framecount`, else ptime × 48):
    /// a packet's payload must be exactly this long (SPEC 5).
    pub frames_per_packet: u32,
}

impl RxParams {
    pub fn from_sdp(sdp: &SdpStream) -> RxParams {
        let mc = sdp.is_multicast();
        RxParams {
            port: sdp.port,
            group: mc.then_some(sdp.dest_ip),
            source: sdp.source_filter_ip,
            encoding: sdp.encoding,
            channels: sdp.channels as usize,
            payload_type: sdp.payload_type,
            ts_offset: sdp.mediaclk_offset.unwrap_or(0) as u32,
            frames_per_packet: sdp.frames_per_packet(),
        }
    }
}

/// SSRC lock state of a subscription (SPEC 5), owned by the rx thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct SsrcLock {
    /// The locked SSRC (None until the first accepted packet).
    pub ssrc: Option<u32>,
    /// Host ns of the last accepted packet with the locked SSRC.
    pub last_ok_host_ns: u64,
}

/// A packet with another SSRC re-locks after the locked one was silent
/// this long.
pub const SSRC_RELOCK_NS: u64 = 200_000_000;

/// Long-lived per-subscription receive state.
pub struct RxRuntime {
    pub params: RxParams,
    pub socket: Socket,
    /// Expected sender address (IPv4 in host order), 0 = any (SPEC 5).
    /// Updated by the control plane (release), read by the rx thread.
    pub origin_filter: AtomicU32,
    /// Sequence tracker, owned by the rx thread.
    pub seq: RtCell<SeqTracker>,
    /// SSRC lock, owned by the rx thread.
    pub ssrc: RtCell<SsrcLock>,
    pub counters: RxCounters,
    /// When the runtime was created (host ns).
    pub created_host_ns: u64,
}

impl RxRuntime {
    pub fn new(params: RxParams, iface_ip: Ipv4Addr) -> io::Result<RxRuntime> {
        let socket = net::rx_socket(params.port, params.group, params.source, iface_ip)?;
        Ok(RxRuntime {
            socket,
            params,
            origin_filter: AtomicU32::new(0),
            seq: RtCell::new(SeqTracker::new()),
            ssrc: RtCell::new(SsrcLock::default()),
            counters: RxCounters::default(),
            created_host_ns: ea_core::hostclock::host_ns(),
        })
    }

    /// Sets the expected sender address (None = any).
    pub fn set_origin_filter(&self, ip: Option<Ipv4Addr>) {
        self.origin_filter.store(
            ip.map(u32::from).unwrap_or(0),
            std::sync::atomic::Ordering::Release,
        );
    }

    /// The socket's file descriptor. RT-safe.
    #[inline]
    pub fn fd(&self) -> libc::c_int {
        self.socket.as_raw_fd()
    }

    /// Discards every datagram already queued on the socket and returns how
    /// many there were (at most `max`). Control plane only, before the
    /// runtime is first published to the rx thread: the socket starts
    /// receiving when it is created, but the rx thread only polls it once
    /// the new stream table is published, which comes after the config
    /// file is saved (with fsync, which can take many milliseconds). Left
    /// in the queue, the packets that arrived meanwhile reach the rx thread
    /// all at once on its first wake for the stream, and the older ones
    /// are counted as `late` although nothing went wrong. Discarding them
    /// costs at most those few milliseconds at the very start of the
    /// stream, which would have been silence anyway.
    pub fn discard_backlog(&self, max: usize) -> usize {
        let mut buf = [0u8; 64];
        let mut n = 0;
        while n < max {
            // SAFETY: plain non-blocking recv(2) into a valid stack buffer;
            // a longer datagram is truncated, which discards it as well.
            let r = unsafe {
                libc::recv(
                    self.fd(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if r < 0 {
                break;
            }
            n += 1;
        }
        n
    }

    /// Whether a datagram with this destination belongs to this stream
    /// (several sockets may share a port). The sender address is checked
    /// separately against `origin_filter`. RT-safe.
    #[inline]
    pub fn accepts(&self, _src: &SocketAddrV4, dst: Option<Ipv4Addr>) -> bool {
        match (self.params.group, dst) {
            (Some(g), Some(d)) => d == g,
            // Destination unknown: rely on the socket's own membership.
            (Some(_), None) => true,
            (None, Some(d)) => !d.is_multicast(),
            (None, None) => true,
        }
    }
}

/// Where each stream channel's samples go (SPEC 7.6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChannelMap {
    /// Stream channel j (0-based) feeds rec channels
    /// `dsts[starts[j]..starts[j+1]]`.
    pub starts: Box<[u16]>,
    /// 0-based rec ring channels, each < channels_rec.
    pub dsts: Box<[u16]>,
}

impl ChannelMap {
    /// Builds the map from, per stream channel, the 1-based inputs it
    /// feeds; inputs outside 1..=channels_rec are dropped.
    pub fn from_inputs(per_channel: &[Vec<u32>], channels_rec: u32) -> ChannelMap {
        let mut starts = Vec::with_capacity(per_channel.len() + 1);
        let mut dsts = Vec::new();
        starts.push(0u16);
        for inputs in per_channel {
            for &i in inputs {
                if i >= 1 && i <= channels_rec {
                    dsts.push((i - 1) as u16);
                }
            }
            starts.push(dsts.len() as u16);
        }
        ChannelMap {
            starts: starts.into_boxed_slice(),
            dsts: dsts.into_boxed_slice(),
        }
    }
}

/// One receive subscription in the RT table.
pub struct RxEntry {
    pub rt: Arc<RxRuntime>,
    pub map: ChannelMap,
}

/// The immutable table the tx and rx threads iterate.
#[derive(Default)]
pub struct StreamTable {
    pub generation: u64,
    pub tx: Vec<TxEntry>,
    /// At most 256, in pollfd order.
    pub rx: Vec<RxEntry>,
    /// Receive latency in samples (SPEC 3.1, default 240).
    pub rx_latency_samples: u64,
    /// P (play ring stride; send slots outside it are silent).
    #[allow(dead_code)]
    pub channels_play: usize,
    /// R (rec ring stride).
    pub channels_rec: usize,
    /// 0-based rec channels whose route was removed or changed by this
    /// table (zeroed once by the rx thread, SPEC 7.6).
    pub released_inputs: Box<[u16]>,
}

/// Plain-data snapshot of transmit counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TxStats {
    pub packets: u64,
    pub bytes: u64,
    pub underruns: u64,
    pub start_silence: u64,
    pub skipped: u64,
    pub send_errors: u64,
    pub late_sends: u64,
}

impl TxCounters {
    pub fn snapshot(&self) -> TxStats {
        TxStats {
            packets: self.packets.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            underruns: self.underruns.load(Relaxed),
            start_silence: self.start_silence.load(Relaxed),
            skipped: self.skipped.load(Relaxed),
            send_errors: self.send_errors.load(Relaxed),
            late_sends: self.late_sends.load(Relaxed),
        }
    }
}

/// Plain-data snapshot of receive counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxStats {
    pub packets: u64,
    pub bytes: u64,
    pub lost: u64,
    pub late: u64,
    pub early: u64,
    pub malformed: u64,
    pub foreign: u64,
    pub relocks: u64,
    pub written: u64,
    pub last_rx_host_ns: u64,
    pub last_written_host_ns: u64,
}

impl RxCounters {
    pub fn snapshot(&self) -> RxStats {
        RxStats {
            packets: self.packets.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            lost: self.lost.load(Relaxed),
            late: self.late.load(Relaxed),
            early: self.early.load(Relaxed),
            malformed: self.malformed.load(Relaxed),
            foreign: self.foreign.load(Relaxed),
            relocks: self.relocks.load(Relaxed),
            written: self.written.load(Relaxed),
            last_rx_host_ns: self.last_rx_host_ns.load(Relaxed),
            last_written_host_ns: self.last_written_host_ns.load(Relaxed),
        }
    }
}

/// Destination socket address of a transmit stream.
pub fn tx_dest(ip: Ipv4Addr, port: u16) -> SockAddr {
    SockAddr::from(SocketAddrV4::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(group: Option<[u8; 4]>, source: Option<[u8; 4]>) -> RxParams {
        RxParams {
            port: 0,
            group: group.map(Ipv4Addr::from),
            source: source.map(Ipv4Addr::from),
            encoding: Encoding::L24,
            channels: 2,
            payload_type: 98,
            ts_offset: 0,
            frames_per_packet: 48,
        }
    }

    #[test]
    fn channel_map_from_inputs() {
        let m = ChannelMap::from_inputs(&[vec![2, 3], vec![], vec![40, 70]], 64);
        assert_eq!(&*m.starts, &[0, 2, 2, 3]);
        assert_eq!(&*m.dsts, &[1, 2, 39]);
    }

    #[test]
    fn discard_backlog_empties_the_queue() {
        let rt = RxRuntime::new(params(None, None), Ipv4Addr::LOCALHOST).unwrap();
        let port = rt
            .socket
            .local_addr()
            .unwrap()
            .as_socket_ipv4()
            .unwrap()
            .port();
        let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        for i in 0..5u8 {
            tx.send_to(&[i; 300], ("127.0.0.1", port)).unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(rt.discard_backlog(3), 3);
        assert_eq!(rt.discard_backlog(100), 2);
        assert_eq!(rt.discard_backlog(100), 0);
        // Later datagrams are received normally.
        tx.send_to(&[9; 10], ("127.0.0.1", port)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut b = [0u8; 64];
        let info = net::recv_with_info(rt.fd(), &mut b).unwrap();
        assert_eq!((info.len, b[0]), (10, 9));
    }

    #[test]
    fn rx_filter() {
        let mc = RxRuntime::new(params(Some([239, 69, 1, 1]), None), Ipv4Addr::LOCALHOST).unwrap();
        let src = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 5004);
        assert!(mc.accepts(&src, Some(Ipv4Addr::new(239, 69, 1, 1))));
        assert!(!mc.accepts(&src, Some(Ipv4Addr::new(239, 69, 1, 2))));
        assert!(!mc.accepts(&src, Some(Ipv4Addr::new(10, 0, 0, 2))));
        let uni = RxRuntime::new(params(None, None), Ipv4Addr::LOCALHOST).unwrap();
        assert!(uni.accepts(&src, Some(Ipv4Addr::new(10, 0, 0, 2))));
        assert!(!uni.accepts(&src, Some(Ipv4Addr::new(239, 69, 1, 1))));
    }

    #[test]
    fn tx_runtime_random_ids() {
        let a = TxRuntime::new(Ipv4Addr::LOCALHOST, net::RTP_IP_TOS).unwrap();
        let b = TxRuntime::new(Ipv4Addr::LOCALHOST, net::RTP_IP_TOS).unwrap();
        // Random 32-bit SSRCs colliding is a 1 in 4 billion event.
        assert_ne!(a.ssrc, b.ssrc);
        assert!(a.seq.load(Relaxed) <= u16::MAX as u32);
    }

    fn udp_sink() -> (std::net::UdpSocket, SocketAddrV4) {
        let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let a = match s.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            _ => unreachable!(),
        };
        (s, a)
    }

    fn peer(sock: &TxSocket) -> SocketAddrV4 {
        sock.socket.peer_addr().unwrap().as_socket_ipv4().unwrap()
    }

    /// SPEC 5, 7.9: config `network.qos` changes the marking of a running
    /// stream's socket in place, and sockets created later (a new
    /// destination) get the new marking.
    #[test]
    fn tx_marking_changes_live_and_sticks() {
        let rt = TxRuntime::new(Ipv4Addr::LOCALHOST, 0x88).unwrap();
        let (_a, a_addr) = udp_sink();
        let (_b, b_addr) = udp_sink();
        let s1 = rt.prepare(a_addr, false).unwrap();
        assert_eq!(net::tos(&s1.socket).unwrap(), 0x88);
        assert_eq!(rt.socket_tos(), Some(0x88));
        rt.set_tos(0xB8);
        assert_eq!(net::tos(&s1.socket).unwrap(), 0xB8, "same socket, in place");
        assert_eq!(rt.socket_tos(), Some(0xB8));
        // New destination while a table holds s1: a new socket, new marking.
        let s2 = rt.prepare(b_addr, false).unwrap();
        assert!(!Arc::ptr_eq(&s1, &s2));
        assert_eq!(net::tos(&s2.socket).unwrap(), 0xB8);
        rt.set_tos(0x88);
        assert_eq!(net::tos(&s2.socket).unwrap(), 0x88);
        assert_eq!(rt.socket_tos(), Some(0x88));
    }

    /// Owner's Mac mini profile: TX sockets are connected to their
    /// destination and send with send(); a new destination gets a newly
    /// connected socket while tables holding the old one keep it.
    #[test]
    fn tx_socket_is_connected_and_follows_the_destination() {
        let rt = TxRuntime::new(Ipv4Addr::LOCALHOST, net::RTP_IP_TOS).unwrap();
        let (a, a_addr) = udp_sink();
        let (b, b_addr) = udp_sink();
        let s1 = rt.prepare(a_addr, false).unwrap();
        assert_eq!(s1.connected, Some(a_addr));
        assert_eq!(peer(&s1), a_addr);
        // Bound to the interface address.
        let local = s1.socket.local_addr().unwrap().as_socket_ipv4().unwrap();
        assert_eq!(*local.ip(), Ipv4Addr::LOCALHOST);
        // Same destination: the same socket, no reconnect.
        let s1b = rt.prepare(a_addr, false).unwrap();
        assert!(Arc::ptr_eq(&s1, &s1b));
        drop(s1b);
        // New destination while a table holds the old socket.
        let s2 = rt.prepare(b_addr, false).unwrap();
        assert!(!Arc::ptr_eq(&s1, &s2));
        assert_eq!(peer(&s2), b_addr);
        assert_eq!(peer(&s1), a_addr, "old table's socket unchanged");
        let any = tx_dest(Ipv4Addr::UNSPECIFIED, 9); // ignored when connected
        s1.send(b"old", &any).unwrap();
        s2.send(b"new", &any).unwrap();
        let mut buf = [0u8; 16];
        let n = a.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"old");
        let n = b.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"new");
        // Back to the first destination after the old tables are gone:
        // still a new socket (a connected socket is never re-connected).
        drop(s1);
        let s3 = rt.prepare(a_addr, false).unwrap();
        assert!(!Arc::ptr_eq(&s2, &s3));
        assert_eq!(peer(&s3), a_addr);
    }

    /// A connected socket reports an ICMP port unreachable on the next
    /// send, which then fails without sending. TxSocket::send repeats it,
    /// so a receiver that appears later gets every packet and no send
    /// error is counted for the ICMP.
    #[test]
    fn connected_send_survives_port_unreachable() {
        let (probe, dest) = udp_sink();
        drop(probe); // nobody listens: the kernel answers with ICMP
        let rt = TxRuntime::new(Ipv4Addr::LOCALHOST, net::RTP_IP_TOS).unwrap();
        let s = rt.prepare(dest, false).unwrap();
        let any = tx_dest(Ipv4Addr::UNSPECIFIED, 9);
        s.send(b"lost", &any).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let Ok(sink) = std::net::UdpSocket::bind(dest) else {
            eprintln!("port {dest} taken meanwhile; skipping");
            return;
        };
        sink.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        for i in 0..5u8 {
            s.send(&[i], &any).expect("send after ICMP");
        }
        let mut buf = [0u8; 4];
        for i in 0..5u8 {
            assert_eq!(sink.recv(&mut buf).unwrap(), 1);
            assert_eq!(buf[0], i);
        }
    }

    /// The first up, non-loopback interface with IPv4 and multicast, if
    /// any (multicast over `lo` is delivered whatever the loopback option
    /// says on Linux, so it cannot show the option).
    fn real_interface() -> Option<Ipv4Addr> {
        crate::netif::list()
            .ok()?
            .into_iter()
            .find(|i| i.up && i.running && !i.loopback && i.multicast && i.ipv4.is_some())
            .and_then(|i| i.ipv4)
    }

    /// IP_MULTICAST_LOOP follows prepare(): off, this host's own receiver
    /// gets nothing; on, it gets the packets; same socket throughout.
    /// TTL 0 keeps the test packets off the network.
    #[test]
    fn multicast_loop_follows_prepare() {
        let Some(ip) = real_interface() else {
            eprintln!("no non-loopback multicast interface; skipping");
            return;
        };
        let group = Ipv4Addr::new(239, 69, 251, 3);
        let rx = net::rx_socket(0, Some(group), None, ip).unwrap();
        let port = rx.local_addr().unwrap().as_socket_ipv4().unwrap().port();
        let dest = SocketAddrV4::new(group, port);
        let rt = TxRuntime::new(ip, net::RTP_IP_TOS).unwrap();
        let mut buf = [0u8; 16];
        let mut drain = || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let mut n = 0;
            while net::recv_with_info(rx.as_raw_fd(), &mut buf).is_ok() {
                n += 1;
            }
            n
        };
        let off = rt.prepare(dest, false).unwrap();
        off.socket.set_multicast_ttl_v4(0).unwrap();
        assert!(!rt.multicast_loop());
        let d = tx_dest(group, port);
        for _ in 0..3 {
            off.send(b"x", &d).unwrap();
        }
        assert_eq!(drain(), 0, "loop off: not delivered to this host");
        let on = rt.prepare(dest, true).unwrap();
        assert!(
            Arc::ptr_eq(&off, &on),
            "same socket, option changed in place"
        );
        assert!(rt.multicast_loop());
        for _ in 0..3 {
            on.send(b"y", &d).unwrap();
        }
        assert_eq!(drain(), 3, "loop on: delivered to this host");
        rt.prepare(dest, false).unwrap();
        on.send(b"z", &d).unwrap();
        assert_eq!(drain(), 0);
    }

    #[test]
    fn params_from_sdp() {
        let sdp = SdpStream::parse(
            "v=0\r\no=- 1 1 IN IP4 10.0.0.9\r\ns=x\r\nc=IN IP4 239.1.2.3/32\r\nt=0 0\r\nm=audio 5006 RTP/AVP 97\r\na=rtpmap:97 L16/48000/4\r\na=mediaclk:direct=1234\r\na=source-filter: incl IN IP4 239.1.2.3 10.0.0.9\r\n",
        )
        .unwrap();
        let p = RxParams::from_sdp(&sdp);
        assert_eq!(p.port, 5006);
        assert_eq!(p.group, Some(Ipv4Addr::new(239, 1, 2, 3)));
        assert_eq!(p.source, Some(Ipv4Addr::new(10, 0, 0, 9)));
        assert_eq!(p.encoding, Encoding::L16);
        assert_eq!(p.channels, 4);
        assert_eq!(p.payload_type, 97);
        assert_eq!(p.ts_offset, 1234);
        assert_eq!(p.frames_per_packet, 48);
    }
}
