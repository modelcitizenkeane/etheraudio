// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! UDP socket construction and an allocation-free `recvmsg` wrapper that
//! reports the packet's destination address (`IP_PKTINFO` on Linux,
//! `IP_RECVDSTADDR` on macOS) and kernel receive timestamp
//! (`SO_TIMESTAMPNS` on Linux, `SO_TIMESTAMP` on macOS), per SPEC 5 and 6.

use std::io;
use std::mem::{size_of, MaybeUninit};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::AsRawFd;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

/// DSCP AF41 for RTP (SPEC 5).
pub const RTP_IP_TOS: u32 = 0x88;
/// Multicast TTL for RTP and SAP (SPEC 5).
pub const RTP_MULTICAST_TTL: u32 = 16;

/// Metadata of one received datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecvInfo {
    /// Datagram length in bytes (truncated to the buffer if larger).
    pub len: usize,
    /// Source address.
    pub src: SocketAddrV4,
    /// Destination address of the IP header, when requested and reported.
    pub dst: Option<Ipv4Addr>,
    /// Kernel receive timestamp on CLOCK_REALTIME in ns, when enabled.
    pub realtime_ns: Option<u64>,
}

fn udp_socket() -> io::Result<Socket> {
    Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
}

fn set_int_opt(
    sock: &Socket,
    level: libc::c_int,
    name: libc::c_int,
    v: libc::c_int,
) -> io::Result<()> {
    // SAFETY: valid fd, option value is a c_int of the stated size.
    let rc = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            level,
            name,
            (&v as *const libc::c_int).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Asks the kernel to report each datagram's destination address.
pub fn enable_dst_addr(sock: &Socket) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    return set_int_opt(sock, libc::IPPROTO_IP, libc::IP_PKTINFO, 1);
    #[cfg(target_vendor = "apple")]
    return set_int_opt(sock, libc::IPPROTO_IP, libc::IP_RECVDSTADDR, 1);
    #[allow(unreachable_code)]
    {
        let _ = sock;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Enables kernel software receive timestamps.
pub fn enable_rx_timestamps(sock: &Socket) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    return set_int_opt(sock, libc::SOL_SOCKET, libc::SO_TIMESTAMPNS, 1);
    #[cfg(target_vendor = "apple")]
    return set_int_opt(sock, libc::SOL_SOCKET, libc::SO_TIMESTAMP, 1);
    #[allow(unreachable_code)]
    {
        let _ = sock;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// A non-blocking UDP socket for sending RTP from `iface_ip`: bound to
/// `iface_ip:0`, `IP_MULTICAST_IF` = `iface_ip`, multicast TTL 16, loopback
/// on, `IP_TOS` 0x88 (SPEC 5).
pub fn tx_socket(iface_ip: Ipv4Addr) -> io::Result<Socket> {
    let s = udp_socket()?;
    s.bind(&SockAddr::from(SocketAddrV4::new(iface_ip, 0)))?;
    s.set_multicast_if_v4(&iface_ip)?;
    s.set_multicast_ttl_v4(RTP_MULTICAST_TTL)?;
    s.set_multicast_loop_v4(true)?;
    if let Err(e) = s.set_tos(RTP_IP_TOS) {
        log::warn!("tx socket: IP_TOS: {e}");
    }
    let _ = s.set_send_buffer_size(256 * 1024);
    s.set_nonblocking(true)?;
    Ok(s)
}

/// A non-blocking UDP socket receiving on `0.0.0.0:port` with
/// `SO_REUSEADDR` + `SO_REUSEPORT` and destination-address reporting. If
/// `group` is a multicast address it is joined on `iface_ip`
/// (source-specific when `source` is given). `IP_MULTICAST_ALL` is turned
/// off on Linux so the socket only gets groups it joined itself.
pub fn rx_socket(
    port: u16,
    group: Option<Ipv4Addr>,
    source: Option<Ipv4Addr>,
    iface_ip: Ipv4Addr,
) -> io::Result<Socket> {
    let s = udp_socket()?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    let _ = s.set_recv_buffer_size(1024 * 1024);
    s.bind(&SockAddr::from(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        port,
    )))?;
    #[cfg(target_os = "linux")]
    {
        let _ = s.set_multicast_all_v4(false);
    }
    if let Some(g) = group.filter(|g| g.is_multicast()) {
        match source {
            Some(src) => s.join_ssm_v4(&src, &g, &iface_ip)?,
            None => s.join_multicast_v4(&g, &iface_ip)?,
        }
    }
    enable_dst_addr(&s)?;
    s.set_nonblocking(true)?;
    Ok(s)
}

/// A multicast socket bound to `0.0.0.0:port` (reuse addr/port), joined
/// to `group` on `iface_ip`, sending via `iface_ip` with the given TTL and
/// TOS, loopback on. Used for SAP and PTP.
pub fn multicast_socket(
    port: u16,
    group: Ipv4Addr,
    iface_ip: Ipv4Addr,
    ttl: u32,
    tos: Option<u32>,
) -> io::Result<Socket> {
    let s = udp_socket()?;
    s.set_reuse_address(true)?;
    s.set_reuse_port(true)?;
    s.bind(&SockAddr::from(SocketAddrV4::new(
        Ipv4Addr::UNSPECIFIED,
        port,
    )))?;
    #[cfg(target_os = "linux")]
    {
        let _ = s.set_multicast_all_v4(false);
    }
    s.join_multicast_v4(&group, &iface_ip)?;
    s.set_multicast_if_v4(&iface_ip)?;
    s.set_multicast_ttl_v4(ttl)?;
    s.set_multicast_loop_v4(true)?;
    if let Some(t) = tos {
        if let Err(e) = s.set_tos(t) {
            log::warn!("socket port {port}: IP_TOS: {e}");
        }
    }
    s.set_nonblocking(true)?;
    Ok(s)
}

/// Control message buffer: aligned for `cmsghdr`, large enough for a
/// timestamp plus a pktinfo/dstaddr message.
#[repr(C, align(8))]
struct CmsgBuf([u8; 256]);

/// Receives one datagram without blocking or allocating (RT-safe).
/// Returns `Err(WouldBlock)` when nothing is queued.
pub fn recv_with_info(fd: libc::c_int, buf: &mut [u8]) -> io::Result<RecvInfo> {
    let mut src = MaybeUninit::<libc::sockaddr_in>::zeroed();
    let mut cbuf = CmsgBuf([0; 256]);
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    // SAFETY: zeroed msghdr is valid; all pointers below outlive the call.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_name = src.as_mut_ptr().cast();
    msg.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.0.as_mut_ptr().cast();
    msg.msg_controllen = cbuf.0.len() as _;
    // SAFETY: msg is fully initialised with valid buffers.
    let n = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_DONTWAIT) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel filled (or left zeroed) the sockaddr_in.
    let sin = unsafe { src.assume_init() };
    let src = SocketAddrV4::new(
        Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)),
        u16::from_be(sin.sin_port),
    );
    let mut info = RecvInfo {
        len: (n as usize).min(buf.len()),
        src,
        dst: None,
        realtime_ns: None,
    };
    // SAFETY: standard CMSG iteration over the buffer the kernel filled;
    // msg_controllen was updated by recvmsg.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            let h = &*c;
            parse_cmsg(h, libc::CMSG_DATA(c), &mut info);
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    Ok(info)
}

/// Decodes one control message into `info`.
///
/// # Safety
/// `data` must point to the payload of `h` as returned by `CMSG_DATA`.
unsafe fn parse_cmsg(h: &libc::cmsghdr, data: *const u8, info: &mut RecvInfo) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        if h.cmsg_level == libc::IPPROTO_IP && h.cmsg_type == libc::IP_PKTINFO {
            let pi: libc::in_pktinfo = std::ptr::read_unaligned(data.cast());
            info.dst = Some(Ipv4Addr::from(u32::from_be(pi.ipi_addr.s_addr)));
        } else if h.cmsg_level == libc::SOL_SOCKET && h.cmsg_type == libc::SCM_TIMESTAMPNS {
            let ts: libc::timespec = std::ptr::read_unaligned(data.cast());
            info.realtime_ns = timespec_ns(ts.tv_sec as i64, ts.tv_nsec as i64);
        }
    }
    #[cfg(target_vendor = "apple")]
    {
        if h.cmsg_level == libc::IPPROTO_IP && h.cmsg_type == libc::IP_RECVDSTADDR {
            let a: libc::in_addr = std::ptr::read_unaligned(data.cast());
            info.dst = Some(Ipv4Addr::from(u32::from_be(a.s_addr)));
        } else if h.cmsg_level == libc::SOL_SOCKET && h.cmsg_type == libc::SCM_TIMESTAMP {
            let tv: libc::timeval = std::ptr::read_unaligned(data.cast());
            info.realtime_ns = timespec_ns(tv.tv_sec as i64, tv.tv_usec as i64 * 1000);
        }
    }
    let _ = (h, data, &info);
}

fn timespec_ns(sec: i64, nsec: i64) -> Option<u64> {
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return None;
    }
    Some(sec as u64 * 1_000_000_000 + nsec as u64)
}

/// Converts a CLOCK_REALTIME kernel timestamp to host ns, given the
/// current `realtime_ns − host_ns` offset (sampled by the caller).
pub fn realtime_to_host_ns(realtime_ns: u64, realtime_minus_host_ns: i64) -> u64 {
    (realtime_ns as i128 - realtime_minus_host_ns as i128).clamp(0, u64::MAX as i128) as u64
}

/// True for errors that just mean "nothing to read / try later".
#[cfg(test)]
pub fn is_would_block(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;

    #[test]
    fn recv_reports_dst_and_timestamp() {
        let rx = rx_socket(0, None, None, Ipv4Addr::LOCALHOST).unwrap();
        enable_rx_timestamps(&rx).unwrap();
        let port = rx.local_addr().unwrap().as_socket_ipv4().unwrap().port();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let before = ea_core::hostclock::realtime_ns();
        tx.send_to(b"hello", ("127.0.0.1", port)).unwrap();
        let mut buf = [0u8; 64];
        let mut info = None;
        for _ in 0..200 {
            match recv_with_info(rx.as_raw_fd(), &mut buf) {
                Ok(i) => {
                    info = Some(i);
                    break;
                }
                Err(e) if is_would_block(&e) => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                Err(e) => panic!("{e}"),
            }
        }
        let info = info.expect("datagram");
        assert_eq!(&buf[..info.len], b"hello");
        assert_eq!(info.src.ip(), &Ipv4Addr::LOCALHOST);
        assert_eq!(info.src.port(), tx.local_addr().unwrap().port());
        assert_eq!(info.dst, Some(Ipv4Addr::LOCALHOST));
        let ts = info.realtime_ns.expect("kernel timestamp");
        assert!(ts + 1_000_000 >= before && ts < before + 5_000_000_000);
        // Nothing more queued.
        let e = recv_with_info(rx.as_raw_fd(), &mut buf).unwrap_err();
        assert!(is_would_block(&e));
    }

    #[test]
    fn multicast_loopback_roundtrip() {
        let group = Ipv4Addr::new(239, 69, 250, 7);
        let rx = rx_socket(0, Some(group), None, Ipv4Addr::LOCALHOST).unwrap();
        let port = rx.local_addr().unwrap().as_socket_ipv4().unwrap().port();
        let tx = tx_socket(Ipv4Addr::LOCALHOST).unwrap();
        tx.send_to(b"mc", &SockAddr::from(SocketAddrV4::new(group, port)))
            .unwrap();
        let mut buf = [0u8; 16];
        for _ in 0..200 {
            match recv_with_info(rx.as_raw_fd(), &mut buf) {
                Ok(i) => {
                    assert_eq!(i.dst, Some(group));
                    assert_eq!(&buf[..i.len], b"mc");
                    return;
                }
                Err(e) if is_would_block(&e) => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                Err(e) => panic!("{e}"),
            }
        }
        panic!("no multicast datagram on loopback");
    }

    #[test]
    fn realtime_conversion() {
        assert_eq!(realtime_to_host_ns(1_000, 400), 600);
        assert_eq!(realtime_to_host_ns(100, 400), 0);
        assert_eq!(timespec_ns(1, 5), Some(1_000_000_005));
        assert_eq!(timespec_ns(-1, 0), None);
    }
}
