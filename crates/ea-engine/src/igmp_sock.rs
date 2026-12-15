// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Raw IGMP sockets for the backup querier and membership refresh (SPEC
//! 7.9). Owned by the `ea-netguard` thread only; never touched by the
//! real-time threads.
//!
//! Two sockets:
//! - The send socket is bound to the interface address (the source of
//!   every query and report), with `IP_MULTICAST_IF`, TTL 1, multicast
//!   loopback off (this Mac's own kernel must not process EtherAudio's v2
//!   queries), TOS 0xC0 and the IP Router Alert option (RFC 2113). Some
//!   switches drop IGMP without Router Alert, so if the option cannot be
//!   set the sockets are not used at all. `IP_HDRINCL` is never used:
//!   Darwin expects `ip_len` and `ip_off` in host order there.
//! - The receive socket is bound to 0.0.0.0. On BSD a socket bound to a
//!   unicast address only gets datagrams sent to that address, and queries
//!   go to 224.0.0.1. It asks for the receiving interface with each
//!   datagram (`IP_RECVIF` / `IP_PKTINFO`) and is limited to the interface
//!   with `IP_BOUND_IF` / `SO_BINDTODEVICE` where possible.
//!
//! Raw sockets need root: the installed engine runs as root under launchd;
//! test engines take the fallback ([`RawOpenError::NotPermitted`]).

use std::io;
use std::mem::{size_of, MaybeUninit};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::igmp;

/// `IP_OPTIONS` (the same value on macOS and Linux; libc lacks it on
/// Apple targets).
const IP_OPTIONS: libc::c_int = 1;
/// IP Router Alert option (RFC 2113): type 148, length 4, value 0.
pub const ROUTER_ALERT: [u8; 4] = [0x94, 0x04, 0x00, 0x00];
/// IP precedence 6 (internetwork control), as kernels mark IGMP.
pub const IGMP_TOS: u8 = 0xC0;

/// One socket option or setup step, so the setup can be checked in tests
/// without root (see [`configure`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SockOpt {
    Bind(SocketAddrV4),
    MulticastIf(Ipv4Addr),
    MulticastTtl(u32),
    MulticastLoop(bool),
    Tos(u8),
    RouterAlert,
    /// Receive only on this interface (name, index). Best effort: the
    /// receive path also filters by [`SockOpt::RecvIf`].
    BoundIf(String, u32),
    /// Report the receiving interface with each datagram.
    RecvIf,
    RecvBuffer(usize),
    NonBlocking,
}

/// The send socket's setup, in order.
pub fn send_options(iface_ip: Ipv4Addr) -> Vec<SockOpt> {
    vec![
        SockOpt::Bind(SocketAddrV4::new(iface_ip, 0)),
        SockOpt::MulticastIf(iface_ip),
        SockOpt::MulticastTtl(1),
        SockOpt::MulticastLoop(false),
        SockOpt::Tos(IGMP_TOS),
        SockOpt::RouterAlert,
        // It never needs to receive; keep its queue small.
        SockOpt::RecvBuffer(4096),
        SockOpt::NonBlocking,
    ]
}

/// The receive socket's setup, in order. Never bound to a unicast address.
pub fn recv_options(ifname: &str, ifindex: u32) -> Vec<SockOpt> {
    vec![
        SockOpt::Bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        SockOpt::BoundIf(ifname.to_owned(), ifindex),
        SockOpt::RecvIf,
        SockOpt::RecvBuffer(64 * 1024),
        SockOpt::NonBlocking,
    ]
}

/// Applies socket options (a real socket, or a recorder in tests).
pub trait OptSink {
    fn apply(&mut self, o: &SockOpt) -> io::Result<()>;
}

/// Why the raw IGMP sockets are not available.
#[derive(Debug)]
pub enum RawOpenError {
    /// Not root (EPERM/EACCES).
    NotPermitted,
    /// The Router Alert option was refused: EtherAudio then sends no IGMP.
    NoRouterAlert(io::Error),
    Other(io::Error),
}

impl RawOpenError {
    /// Plain words for the status.
    pub fn reason(&self) -> String {
        match self {
            RawOpenError::NotPermitted => "EtherAudio cannot send IGMP messages here: it needs to \
                run as the system service (raw network access needs administrator rights)."
                .to_owned(),
            RawOpenError::NoRouterAlert(e) => format!(
                "macOS refused the Router Alert option that IGMP messages need ({e}), so \
                 EtherAudio sends no IGMP messages."
            ),
            RawOpenError::Other(e) => format!("EtherAudio cannot open its IGMP sockets: {e}."),
        }
    }

    /// Worth trying again later.
    pub fn retry(&self) -> bool {
        matches!(self, RawOpenError::Other(_))
    }
}

/// Applies `opts` in order. Router Alert failing is
/// [`RawOpenError::NoRouterAlert`]; `BoundIf` failing is only logged.
pub fn configure(sink: &mut dyn OptSink, opts: &[SockOpt]) -> Result<(), RawOpenError> {
    for o in opts {
        match sink.apply(o) {
            Ok(()) => {}
            Err(e) if *o == SockOpt::RouterAlert => return Err(RawOpenError::NoRouterAlert(e)),
            Err(e) if matches!(o, SockOpt::BoundIf(..)) => {
                log::info!("igmp: cannot limit the receive socket to the interface ({e}); filtering by interface instead");
            }
            Err(e) => return Err(RawOpenError::Other(e)),
        }
    }
    Ok(())
}

fn set_int(sock: &Socket, level: libc::c_int, name: libc::c_int, v: libc::c_int) -> io::Result<()> {
    set_bytes(sock, level, name, &v.to_ne_bytes())
}

fn set_bytes(sock: &Socket, level: libc::c_int, name: libc::c_int, v: &[u8]) -> io::Result<()> {
    // SAFETY: valid fd; the option value is `v.len()` readable bytes.
    let rc = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            level,
            name,
            v.as_ptr().cast(),
            v.len() as libc::socklen_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

struct SocketSink<'a>(&'a Socket);

impl OptSink for SocketSink<'_> {
    fn apply(&mut self, o: &SockOpt) -> io::Result<()> {
        let s = self.0;
        match o {
            SockOpt::Bind(a) => s.bind(&SockAddr::from(*a)),
            SockOpt::MulticastIf(ip) => s.set_multicast_if_v4(ip),
            SockOpt::MulticastTtl(t) => s.set_multicast_ttl_v4(*t),
            SockOpt::MulticastLoop(on) => s.set_multicast_loop_v4(*on),
            SockOpt::Tos(t) => s.set_tos(u32::from(*t)),
            SockOpt::RouterAlert => set_bytes(s, libc::IPPROTO_IP, IP_OPTIONS, &ROUTER_ALERT),
            SockOpt::BoundIf(name, index) => {
                #[cfg(target_vendor = "apple")]
                {
                    let _ = name;
                    set_int(
                        s,
                        libc::IPPROTO_IP,
                        libc::IP_BOUND_IF,
                        *index as libc::c_int,
                    )
                }
                #[cfg(target_os = "linux")]
                {
                    let _ = index;
                    s.bind_device(Some(name.as_bytes()))
                }
                #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
                {
                    let _ = (name, index);
                    Err(io::Error::from(io::ErrorKind::Unsupported))
                }
            }
            SockOpt::RecvIf => {
                #[cfg(target_vendor = "apple")]
                {
                    set_int(s, libc::IPPROTO_IP, libc::IP_RECVIF, 1)
                }
                #[cfg(target_os = "linux")]
                {
                    set_int(s, libc::IPPROTO_IP, libc::IP_PKTINFO, 1)
                }
                #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
                {
                    Err(io::Error::from(io::ErrorKind::Unsupported))
                }
            }
            SockOpt::RecvBuffer(n) => s.set_recv_buffer_size(*n),
            SockOpt::NonBlocking => s.set_nonblocking(true),
        }
    }
}

fn raw_socket() -> Result<Socket, RawOpenError> {
    Socket::new(
        Domain::IPV4,
        Type::RAW,
        Some(Protocol::from(libc::IPPROTO_IGMP)),
    )
    .map_err(|e| match e.raw_os_error() {
        Some(libc::EPERM) | Some(libc::EACCES) => RawOpenError::NotPermitted,
        _ => RawOpenError::Other(e),
    })
}

/// The interface index of `name`, or None.
pub fn if_index(name: &str) -> Option<u32> {
    let c = std::ffi::CString::new(name).ok()?;
    // SAFETY: valid NUL-terminated string.
    let i = unsafe { libc::if_nametoindex(c.as_ptr()) };
    (i != 0).then_some(i)
}

/// The raw IGMP sockets on one interface.
pub struct RawIgmp {
    send: Socket,
    recv: Socket,
    ifindex: u32,
}

/// Opens both sockets on interface `ifname` with address `iface_ip`.
pub fn open(iface_ip: Ipv4Addr, ifname: &str) -> Result<RawIgmp, RawOpenError> {
    let send = raw_socket()?;
    let ifindex = if_index(ifname).ok_or_else(|| {
        RawOpenError::Other(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface {ifname}"),
        ))
    })?;
    configure(&mut SocketSink(&send), &send_options(iface_ip))?;
    let recv = raw_socket()?;
    configure(&mut SocketSink(&recv), &recv_options(ifname, ifindex))?;
    Ok(RawIgmp {
        send,
        recv,
        ifindex,
    })
}

/// Control message buffer for the receiving interface.
#[repr(C, align(8))]
struct CmsgBuf([u8; 128]);

impl RawIgmp {
    /// Sends one IGMPv2 general query to 224.0.0.1.
    pub fn send_query(&self) -> io::Result<()> {
        let p = igmp::v2_general_query(igmp::MAX_RESP_DS);
        self.send_to(&p, igmp::ALL_SYSTEMS)
    }

    /// Sends one IGMPv2 membership report for `group`, to `group`.
    pub fn send_report(&self, group: Ipv4Addr) -> io::Result<()> {
        self.send_to(&igmp::v2_report(group), group)
    }

    fn send_to(&self, p: &[u8], dst: Ipv4Addr) -> io::Result<()> {
        let n = self
            .send
            .send_to(p, &SockAddr::from(SocketAddrV4::new(dst, 0)))?;
        if n == p.len() {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::WriteZero, "short send"))
        }
    }

    /// The receive socket's descriptor, for `poll`.
    pub fn recv_fd(&self) -> libc::c_int {
        self.recv.as_raw_fd()
    }

    /// Discards anything queued on the send socket (it is bound to a
    /// unicast address, so that is rare).
    pub fn drain_send_socket(&self) {
        let mut buf = [MaybeUninit::<u8>::uninit(); 512];
        for _ in 0..64 {
            if self.send.recv(&mut buf).is_err() {
                break;
            }
        }
    }

    /// Receives one datagram from this interface without blocking:
    /// `Ok(None)` when nothing is queued. Datagrams from other interfaces
    /// are skipped.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        loop {
            match recv_ifindex(self.recv.as_raw_fd(), buf) {
                Ok((n, idx)) => {
                    if idx.is_some_and(|i| i != self.ifindex) {
                        continue;
                    }
                    return Ok(Some(n));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

/// `recvmsg` returning the length and the receiving interface index from
/// the control messages, when reported.
fn recv_ifindex(fd: libc::c_int, buf: &mut [u8]) -> io::Result<(usize, Option<u32>)> {
    let mut src = MaybeUninit::<libc::sockaddr_in>::zeroed();
    let mut cbuf = CmsgBuf([0; 128]);
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    // SAFETY: zeroed msghdr is valid; fields set below point to live
    // buffers for the duration of the call.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_name = src.as_mut_ptr().cast();
    msg.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.0.as_mut_ptr().cast();
    msg.msg_controllen = cbuf.0.len() as _;
    // SAFETY: valid fd and msghdr.
    let n = unsafe { libc::recvmsg(fd, &mut msg, 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut index = None;
    // SAFETY: iterating the control messages the kernel wrote into cbuf.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            let h = &*c;
            #[cfg(target_vendor = "apple")]
            if h.cmsg_level == libc::IPPROTO_IP && h.cmsg_type == libc::IP_RECVIF {
                let dl = libc::CMSG_DATA(c).cast::<libc::sockaddr_dl>();
                index = Some(u32::from(std::ptr::read_unaligned(dl).sdl_index));
            }
            #[cfg(target_os = "linux")]
            if h.cmsg_level == libc::IPPROTO_IP && h.cmsg_type == libc::IP_PKTINFO {
                let pi = libc::CMSG_DATA(c).cast::<libc::in_pktinfo>();
                index = Some(std::ptr::read_unaligned(pi).ipi_ifindex as u32);
            }
            let _ = h;
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    Ok((n as usize, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        applied: Vec<SockOpt>,
        fail: Option<SockOpt>,
    }

    impl OptSink for Recorder {
        fn apply(&mut self, o: &SockOpt) -> io::Result<()> {
            if self.fail.as_ref() == Some(o) {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            self.applied.push(o.clone());
            Ok(())
        }
    }

    #[test]
    fn send_socket_setup() {
        let ip = Ipv4Addr::new(10, 10, 10, 90);
        let mut r = Recorder::default();
        configure(&mut r, &send_options(ip)).unwrap();
        for want in [
            SockOpt::Bind(SocketAddrV4::new(ip, 0)),
            SockOpt::MulticastIf(ip),
            SockOpt::MulticastTtl(1),
            SockOpt::MulticastLoop(false),
            SockOpt::Tos(0xC0),
            SockOpt::RouterAlert,
            SockOpt::NonBlocking,
        ] {
            assert!(
                r.applied.contains(&want),
                "{want:?} missing in {:?}",
                r.applied
            );
        }
        assert_eq!(ROUTER_ALERT, [0x94, 0x04, 0x00, 0x00]);
    }

    /// The receive socket is never bound to a unicast address: on BSD it
    /// would then miss queries sent to 224.0.0.1.
    #[test]
    fn recv_socket_is_bound_to_any() {
        let mut r = Recorder::default();
        configure(&mut r, &recv_options("en0", 4)).unwrap();
        let binds: Vec<_> = r
            .applied
            .iter()
            .filter_map(|o| match o {
                SockOpt::Bind(a) => Some(*a),
                _ => None,
            })
            .collect();
        assert_eq!(binds, [SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)]);
        assert!(r.applied.contains(&SockOpt::RecvIf));
        assert!(r.applied.contains(&SockOpt::BoundIf("en0".into(), 4)));
        assert!(!r.applied.iter().any(|o| matches!(o, SockOpt::RouterAlert)));
    }

    /// Without Router Alert nothing is sent at all (fail closed).
    #[test]
    fn router_alert_refused_fails_closed() {
        let mut r = Recorder {
            fail: Some(SockOpt::RouterAlert),
            ..Recorder::default()
        };
        let e = configure(&mut r, &send_options(Ipv4Addr::LOCALHOST)).unwrap_err();
        assert!(matches!(e, RawOpenError::NoRouterAlert(_)));
        assert!(!e.retry());
        assert!(e.reason().contains("Router Alert"));
        // BoundIf is best effort.
        let mut r = Recorder {
            fail: Some(SockOpt::BoundIf("en0".into(), 4)),
            ..Recorder::default()
        };
        configure(&mut r, &recv_options("en0", 4)).unwrap();
        assert!(r.applied.contains(&SockOpt::RecvIf));
        // Anything else is an error worth retrying.
        let mut r = Recorder {
            fail: Some(SockOpt::RecvIf),
            ..Recorder::default()
        };
        assert!(configure(&mut r, &recv_options("en0", 4))
            .unwrap_err()
            .retry());
    }

    /// The Router Alert bytes are accepted by the kernel as an IP option
    /// (checked on a UDP socket, which needs no root).
    #[test]
    fn router_alert_option_is_accepted() {
        let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
        set_bytes(&s, libc::IPPROTO_IP, IP_OPTIONS, &ROUTER_ALERT).unwrap();
    }

    /// Without root the sockets cannot be opened: a plain reason, no panic.
    #[test]
    fn not_root_is_not_permitted() {
        // SAFETY: plain getter.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let lo = if cfg!(target_os = "linux") {
            "lo"
        } else {
            "lo0"
        };
        match open(Ipv4Addr::LOCALHOST, lo) {
            Err(e @ RawOpenError::NotPermitted) => {
                assert!(e.reason().contains("system service"));
                assert!(!e.retry());
                assert!(!e.reason().contains('\u{2014}'));
            }
            Err(e) => panic!("unexpected error {e:?}"),
            Ok(_) => panic!("raw socket opened without root"),
        }
    }
}
