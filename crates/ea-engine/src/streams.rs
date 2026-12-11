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
use std::sync::Arc;

use ea_core::l24::Encoding;
use ea_core::rtp::SeqTracker;
use ea_core::sdp::SdpStream;
use socket2::{SockAddr, Socket};

use crate::net;

/// Frames per transmitted packet (1 ms at 48 kHz, SPEC 5).
pub const TX_FRAMES_PER_PACKET: u64 = 48;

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
    /// Packets that contained silence because the driver had not written
    /// the samples while IO was running.
    pub underruns: AtomicU64,
    /// Packets skipped because the tx thread fell behind.
    pub skipped: AtomicU64,
    /// sendto() failures.
    pub send_errors: AtomicU64,
}

/// Long-lived per-stream transmit state, shared across stream tables.
pub struct TxRuntime {
    pub socket: Socket,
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
    /// Creates the runtime with a fresh socket and random SSRC and initial
    /// sequence number from the OS RNG (SPEC 5).
    pub fn new(iface_ip: Ipv4Addr) -> io::Result<TxRuntime> {
        let socket = net::tx_socket(iface_ip)?;
        let mut r = [0u8; 6];
        getrandom::getrandom(&mut r).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(TxRuntime {
            socket,
            ssrc: u32::from_le_bytes([r[0], r[1], r[2], r[3]]),
            seq: AtomicU32::new(u16::from_le_bytes([r[4], r[5]]) as u32),
            next_sample: AtomicU64::new(0),
            epoch: AtomicU32::new(0),
            counters: TxCounters::default(),
        })
    }
}

/// One enabled transmit stream in the RT table.
pub struct TxEntry {
    pub rt: Arc<TxRuntime>,
    pub dest: SockAddr,
    /// 0-based first play ring channel.
    pub first_ch: usize,
    pub channels: usize,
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
    /// Host ns of the last accepted packet (0 = never).
    pub last_rx_host_ns: AtomicU64,
}

/// Parameters that define a receive socket and decoder. Two configs with
/// equal params can share one runtime.
#[derive(Clone, Debug, PartialEq)]
pub struct RxParams {
    pub port: u16,
    /// Multicast group to join and to require as destination (None for
    /// unicast).
    pub group: Option<Ipv4Addr>,
    /// Required source address (SDP source-filter).
    pub source: Option<Ipv4Addr>,
    pub encoding: Encoding,
    pub channels: usize,
    pub payload_type: u8,
    /// RTP timestamp offset (`a=mediaclk:direct=<offset>`).
    pub ts_offset: u32,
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
        }
    }
}

/// Long-lived per-stream receive state.
pub struct RxRuntime {
    pub params: RxParams,
    pub socket: Socket,
    /// Sequence tracker, owned by the rx thread.
    pub seq: RtCell<SeqTracker>,
    pub counters: RxCounters,
}

impl RxRuntime {
    pub fn new(params: RxParams, iface_ip: Ipv4Addr) -> io::Result<RxRuntime> {
        let socket = net::rx_socket(params.port, params.group, params.source, iface_ip)?;
        Ok(RxRuntime {
            socket,
            params,
            seq: RtCell::new(SeqTracker::new()),
            counters: RxCounters::default(),
        })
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

    /// Whether a datagram with these addresses belongs to this stream
    /// (several sockets may share a port). RT-safe.
    #[inline]
    pub fn accepts(&self, src: &SocketAddrV4, dst: Option<Ipv4Addr>) -> bool {
        if let Some(s) = self.params.source {
            if *src.ip() != s {
                return false;
            }
        }
        match (self.params.group, dst) {
            (Some(g), Some(d)) => d == g,
            // Destination unknown: rely on the socket's own membership.
            (Some(_), None) => true,
            (None, Some(d)) => !d.is_multicast(),
            (None, None) => true,
        }
    }
}

/// One enabled receive stream in the RT table.
pub struct RxEntry {
    pub rt: Arc<RxRuntime>,
    /// 0-based first rec ring channel.
    pub first_ch: usize,
}

/// The immutable table the tx and rx threads iterate.
#[derive(Default)]
pub struct StreamTable {
    pub tx: Vec<TxEntry>,
    pub rx: Vec<RxEntry>,
    /// Receive latency in samples (SPEC 3.1, default 240).
    pub rx_latency_samples: u64,
}

/// Plain-data snapshot of transmit counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TxStats {
    pub packets: u64,
    pub bytes: u64,
    pub underruns: u64,
    pub skipped: u64,
    pub send_errors: u64,
}

impl TxCounters {
    pub fn snapshot(&self) -> TxStats {
        TxStats {
            packets: self.packets.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            underruns: self.underruns.load(Relaxed),
            skipped: self.skipped.load(Relaxed),
            send_errors: self.send_errors.load(Relaxed),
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
    pub last_rx_host_ns: u64,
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
            last_rx_host_ns: self.last_rx_host_ns.load(Relaxed),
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
        }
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
        let sf = RxRuntime::new(
            params(Some([239, 69, 1, 1]), Some([10, 0, 0, 9])),
            Ipv4Addr::LOCALHOST,
        )
        .unwrap();
        assert!(!sf.accepts(&src, Some(Ipv4Addr::new(239, 69, 1, 1))));
        let uni = RxRuntime::new(params(None, None), Ipv4Addr::LOCALHOST).unwrap();
        assert!(uni.accepts(&src, Some(Ipv4Addr::new(10, 0, 0, 2))));
        assert!(!uni.accepts(&src, Some(Ipv4Addr::new(239, 69, 1, 1))));
    }

    #[test]
    fn tx_runtime_random_ids() {
        let a = TxRuntime::new(Ipv4Addr::LOCALHOST).unwrap();
        let b = TxRuntime::new(Ipv4Addr::LOCALHOST).unwrap();
        // Random 32-bit SSRCs colliding is a 1 in 4 billion event.
        assert_ne!(a.ssrc, b.ssrc);
        assert!(a.seq.load(Relaxed) <= u16::MAX as u32);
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
    }
}
