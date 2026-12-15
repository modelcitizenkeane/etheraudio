// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTP engine tests on loopback. Every engine and the leader simulator
//! (tools/ptp-leader-sim) use test port numbers chosen per test
//! (`--test-ptp-ports`), never UDP 319/320, so an installed engine on this
//! machine is never disturbed and tests can run in parallel.

mod common;

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{base_config, EngineProc};
use ea_core::hostclock;
use ea_core::ptp::msg::{Body, Message};
use ptp_leader_sim::{RespDest, SimConfig};
use serde_json::{json, Value};

/// Two distinct free UDP ports for one test (event, general).
fn test_ports() -> (u16, u16) {
    let a = UdpSocket::bind("0.0.0.0:0").unwrap();
    let b = UdpSocket::bind("0.0.0.0:0").unwrap();
    (
        a.local_addr().unwrap().port(),
        b.local_addr().unwrap().port(),
    )
}

fn ports_arg((e, g): (u16, u16)) -> String {
    format!("{e},{g}")
}

fn start(name: &str, mode: &str, ports: (u16, u16)) -> EngineProc {
    let arg = ports_arg(ports);
    EngineProc::start(name, base_config(mode), &["--test-ptp-ports", &arg])
}

fn sim(ports: (u16, u16), f: impl FnOnce(&mut SimConfig)) -> ptp_leader_sim::SimHandle {
    let mut c = SimConfig {
        iface_ip: Ipv4Addr::LOCALHOST,
        event_port: ports.0,
        general_port: ports.1,
        ..SimConfig::default()
    };
    f(&mut c);
    ptp_leader_sim::spawn(c).expect("start the leader simulator")
}

fn warnings(st: &Value) -> Vec<String> {
    st["clock"]["warnings"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|w| w.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn wait_status(e: &EngineProc, secs: u64, what: &str, mut ok: impl FnMut(&Value) -> bool) -> Value {
    e.wait_for(Duration::from_secs(secs), |e| {
        let st = e.get("status");
        ok(&st).then_some(st)
    })
    .unwrap_or_else(|| panic!("{what}: {}\n{}", e.get("status"), e.log()))
}

#[test]
fn leader_and_follower_lock_on_loopback() {
    let ports = test_ports();
    let mut a = start("ptp-leader", "leader", ports);
    let mut b = start("ptp-follower", "follower", ports);

    let sa = a.get("status");
    assert_eq!(sa["clock"]["ptp_enabled"], true, "{sa}");
    assert_eq!(sa["clock"]["ptp_error"], Value::Null);
    let a_identity = sa["clock"]["identity"].as_str().unwrap().to_owned();

    let sb = wait_status(&b, 25, "follower never locked", |st| {
        st["clock"]["locked"] == true && st["clock"]["ptp"]["delay_samples"].as_u64() > Some(0)
    });
    assert_eq!(sb["clock"]["role"], "follower");
    assert_eq!(sb["clock"]["gm_identity"], a_identity.as_str());
    assert_eq!(sb["clock"]["master_ip"], "127.0.0.1");
    assert_eq!(sb["clock"]["delay_missing"], false);
    assert!(warnings(&sb).is_empty(), "{sb}");
    let sa = a.get("status");
    assert_eq!(sa["clock"]["role"], "leader");
    assert_eq!(sa["clock"]["locked"], true);
    assert_eq!(sa["clock"]["master_ip"], Value::Null);
    assert!(
        sa["clock"]["ptp"]["rx_delay_req"].as_u64() > Some(0),
        "{sa}"
    );
    assert_eq!(sa["engine_state"], 2);
    // Engine state reaches 2 (PTP locked) in B's shared memory.
    let ok = b.wait_for(Duration::from_secs(2), |b| {
        (b.get("status")["engine_state"] == 2).then_some(())
    });
    assert!(ok.is_some());
    assert!(
        sb["clock"]["offset_ns"].as_i64().unwrap().abs() < 50_000,
        "{sb}"
    );

    // Both media clocks agree: within 10 samples (~200 µs) after settling.
    std::thread::sleep(Duration::from_secs(2));
    let (sha, shb) = (a.shm(), b.shm());
    let now = hostclock::host_ns();
    let ma = sha
        .header()
        .read_clock_blocking()
        .unwrap()
        .media_at_u64(now);
    let mb = shb
        .header()
        .read_clock_blocking()
        .unwrap()
        .media_at_u64(now);
    assert!(
        ma.abs_diff(mb) <= 10,
        "media clocks differ by {} samples",
        ma.abs_diff(mb)
    );
    assert_eq!(shb.header().engine_state.load(Ordering::Acquire), 2);
    assert!(a.log().contains("--test-ptp-ports"));

    assert!(b.terminate().success());
    assert!(a.terminate().success());
}

/// Fix 1 end to end: a leader at +10 ppm that never answers Delay_Req.
/// The engine locks to its rate without stepping and says why the delay
/// measurement is missing; all diagnostics are in the status.
#[test]
fn follows_leader_that_never_answers_delay_req() {
    let ports = test_ports();
    let leader = sim(ports, |c| {
        c.ppm = 10.0;
        c.resp_dest = RespDest::None;
    });
    let mut e = start("ptp-nodelay", "auto", ports);
    let st = wait_status(&e, 25, "no lock without Delay_Resp", |st| {
        st["clock"]["locked"] == true && st["clock"]["delay_missing"] == true
    });
    let c = &st["clock"];
    assert_eq!(c["role"], "follower");
    assert_eq!(c["mean_path_delay_ns"], 0);
    assert_eq!(c["master_ip"], "127.0.0.1");
    assert_eq!(c["gm_identity"], "02-50-54-FF-FE-51-4D-01");
    assert!(c["ptp"]["rx_sync"].as_u64() > Some(10), "{c}");
    assert!(c["ptp"]["rx_follow_up"].as_u64() > Some(10), "{c}");
    assert!(c["ptp"]["tx_delay_req"].as_u64() > Some(0), "{c}");
    assert_eq!(c["ptp"]["delay_samples"], 0);
    assert_eq!(c["ptp"]["rx_delay_resp"], 0);
    assert_eq!(c["ptp"]["unmatched_delay_resp"], 0);
    assert!(c["freq_ppm"].is_number());
    let fm = &c["foreign_masters"][0];
    assert_eq!(fm["priority1"], 100);
    assert_eq!(fm["clock_class"], 6);
    assert_eq!(fm["ip"], "127.0.0.1");
    assert_eq!(fm["qualified"], true);
    let w = warnings(&st);
    assert!(
        w.iter().any(|w| w.contains("no delay measurement yet")),
        "{w:?}"
    );
    // At most one Delay_Req per second while the leader's interval is unknown.
    let n0 = c["ptp"]["tx_delay_req"].as_u64().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    let st2 = e.get("status");
    let c2 = &st2["clock"];
    let n = c2["ptp"]["tx_delay_req"].as_u64().unwrap() - n0;
    assert!((3..=7).contains(&n), "{n} Delay_Req in 5 s");
    // No steps after locking: the rate is followed, not stepped.
    assert_eq!(c2["ptp"]["steps"], c["ptp"]["steps"], "{c2}");
    assert_eq!(c2["media_steps"], c["media_steps"], "{c2}");
    assert_eq!(c2["locked"], true);
    let rep = leader.stop().unwrap();
    assert!(rep.rx_delay_req > 0);
    assert_eq!(rep.tx_delay_resp, 0);
    assert!(e.terminate().success());
}

/// A real Dante leader's time is never within 1 ms of this Mac's own TAI
/// (REALTIME plus 37 s), so following it steps the clock once, at the
/// first lock, and never again. The simulator starts 250 ms off
/// (`--offset-ms 250`); the other tests start it at the Mac's own TAI and
/// so never see this step.
#[test]
fn one_step_at_first_lock_then_none() {
    let ports = test_ports();
    let leader = sim(ports, |c| {
        c.ppm = 20.0;
        c.offset_ns = 250_000_000;
    });
    let mut e = start("ptp-offset", "auto", ports);
    let st = wait_status(&e, 25, "never locked to a leader 250 ms off", |st| {
        st["clock"]["locked"] == true && st["clock"]["ptp"]["delay_samples"].as_u64() > Some(0)
    });
    let c = &st["clock"];
    assert_eq!(c["role"], "follower");
    assert_eq!(c["media_steps"], 1, "{c}");
    assert_eq!(c["ptp"]["steps"], 1, "{c}");
    assert!(e.log().contains("ptp: stepping clock by"), "{}", e.log());
    std::thread::sleep(Duration::from_secs(8));
    let c2 = &e.get("status")["clock"];
    assert_eq!(c2["locked"], true, "{c2}");
    assert_eq!(c2["media_steps"], 1, "{c2}");
    assert_eq!(c2["ptp"]["steps"], 1, "{c2}");
    drop(leader);
    assert!(e.terminate().success());
}

/// Delay_Resps among the datagrams waiting on `sock`.
fn delay_resps(sock: &UdpSocket) -> usize {
    let mut buf = [0u8; 1500];
    let mut n = 0;
    while let Ok((len, _)) = sock.recv_from(&mut buf) {
        if let Ok(Some(Message {
            body: Body::DelayResp { .. },
            ..
        })) = Message::parse(&buf[..len])
        {
            n += 1;
        }
    }
    n
}

/// Fix 2 and its cost. A program that bound the wildcard PTP ports first
/// (standing in for Dante Virtual Soundcard) gets every unicast datagram on
/// macOS. By default the engine leaves it that way: the leader's unicast
/// Delay_Resps reach the older socket, and the engine follows without a
/// path delay (fix 1). With `ptp.unicast_replies` turned on (live, no
/// restart) the engine's interface-address sockets receive them instead,
/// so the path delay is measured and the older socket gets none.
#[test]
fn unicast_delay_resp_goes_to_older_socket_unless_unicast_replies() {
    let ports = test_ports();
    let older = |port: u16| {
        let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
        s.set_reuse_address(true).unwrap();
        s.set_reuse_port(true).unwrap();
        let addr: SocketAddr = ([0, 0, 0, 0], port).into();
        s.bind(&addr.into()).unwrap();
        s.set_nonblocking(true).unwrap();
        UdpSocket::from(s)
    };
    let (older_event, older_general) = (older(ports.0), older(ports.1));
    let mut e = start("ptp-unicast", "follower", ports);
    let leader = sim(ports, |c| c.resp_dest = RespDest::Unicast);

    // Default: the older socket keeps the unicast replies.
    let st = wait_status(&e, 25, "never followed without a delay measurement", |st| {
        st["clock"]["locked"] == true && st["clock"]["delay_missing"] == true
    });
    assert_eq!(st["clock"]["ptp"]["delay_samples"], 0, "{st}");
    assert!(
        delay_resps(&older_general) > 0,
        "the older socket lost its unicast"
    );

    // Turn on unicast_replies: the engine takes them from now on.
    let mut cfg = e.get("config");
    assert_eq!(cfg["ptp"]["unicast_replies"], false, "{cfg}");
    cfg["ptp"]["unicast_replies"] = json!(true);
    let (code, v) = e.request("PUT", "config", Some(&cfg));
    assert_eq!(code, 200, "{v}");
    let st = wait_status(&e, 25, "no delay measurement over unicast", |st| {
        st["clock"]["ptp"]["delay_samples"].as_u64() > Some(2) && st["clock"]["locked"] == true
    });
    let c = &st["clock"];
    assert_eq!(c["delay_missing"], false);
    assert!(
        c["mean_path_delay_ns"].as_i64().unwrap().abs() < 1_000_000,
        "{c}"
    );
    delay_resps(&older_general);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        delay_resps(&older_general),
        0,
        "unicast Delay_Resp went to the older socket"
    );
    let rep = leader.stop().unwrap();
    assert!(rep.tx_delay_resp > 0);
    assert!(e.log().contains("for unicast replies"), "{}", e.log());
    drop(older_event);
    assert!(e.terminate().success());
}

/// Fix 3: while another program holds the PTP port without sharing it,
/// PTP is off with the reason in the status; a clock setting changed
/// meanwhile is kept. When the port is freed, PTP starts within about 5 s
/// without a restart and with the new setting (clock mode and priority
/// markings).
#[test]
fn ptp_starts_when_port_is_freed_and_applies_settings() {
    let ports = test_ports();
    // No SO_REUSEPORT: the engine cannot share this port.
    let holder = UdpSocket::bind(("0.0.0.0", ports.0)).unwrap();
    let mut e = start("ptp-retry", "auto", ports);
    let st = e.get("status");
    let c = &st["clock"];
    assert_eq!(c["ptp_enabled"], false, "{st}");
    let reason = c["ptp_error"].as_str().unwrap();
    assert!(
        reason.contains(&format!("UDP port {} is in use", ports.0)),
        "{reason}"
    );
    let w = warnings(&st);
    assert!(w[0].starts_with("PTP is off: UDP port"), "{w:?}");
    assert!(!w[0].contains('\u{2014}'), "no em dashes");
    assert_eq!(c["role"], "freerun");

    let mut cfg = e.get("config");
    cfg["ptp"]["mode"] = json!("leader");
    let (code, v) = e.request("PUT", "config", Some(&cfg));
    assert_eq!(code, 200, "{v}");
    let st = wait_status(&e, 3, "mode not reported", |st| {
        st["clock"]["mode"] == "leader"
    });
    assert_eq!(st["clock"]["ptp_enabled"], false);
    // Markings changed while PTP is off apply when the ports open.
    let (code, v) = e.request("PUT", "network", Some(&json!({ "qos": "dante_cs7" })));
    assert_eq!(code, 200, "{v}");
    assert_eq!(
        v["qos"]["socket_tos"]["ptp_event"],
        Value::Null,
        "no socket yet"
    );

    drop(holder);
    let st = wait_status(&e, 12, "PTP did not start after the port was freed", |st| {
        st["clock"]["ptp_enabled"] == true && st["clock"]["role"] == "leader"
    });
    assert_eq!(st["clock"]["ptp_error"], Value::Null);
    assert!(warnings(&st).is_empty(), "{st}");
    assert!(st["clock"]["ptp"]["tx_sync"].as_u64().is_some());
    assert!(e.log().contains("PTP is on (mode leader)"), "{}", e.log());
    let t = e
        .wait_for(Duration::from_secs(3), |e| {
            let t = e.get("network")["qos"]["socket_tos"].clone();
            (!t["ptp_event"].is_null()).then_some(t)
        })
        .expect("PTP markings not reported");
    assert_eq!(
        (&t["ptp_event"], &t["ptp_general"]),
        (&json!(0xE0), &json!(0xB8))
    );
    assert!(e.terminate().success());
}

/// Fix 6: in leader mode, a better leader on the network is reported.
#[test]
fn leader_mode_warns_about_another_leader() {
    let ports = test_ports();
    let mut e = start("ptp-two-leaders", "leader", ports);
    let leader = sim(ports, |_| {});
    let st = wait_status(&e, 15, "no warning about the other leader", |st| {
        st["clock"]["other_leader"].is_object()
    });
    let c = &st["clock"];
    assert_eq!(c["role"], "leader");
    assert_eq!(c["other_leader"]["priority1"], 100);
    assert_eq!(c["other_leader"]["ip"], "127.0.0.1");
    assert!(
        warnings(&st).contains(
            &"Another clock leader is on the network. Set Clock role to Automatic.".to_owned()
        ),
        "{st}"
    );
    drop(leader);
    // Its Announces stop: the warning clears after the announce timeout.
    wait_status(&e, 10, "warning did not clear", |st| {
        st["clock"]["other_leader"].is_null()
    });
    assert!(e.log().contains("two leaders"));
    assert!(e.terminate().success());
}

/// `--no-ptp`: PTP is off and the status says why.
#[test]
fn no_ptp_status_explains() {
    let mut e = EngineProc::start("ptp-off", base_config("auto"), &["--no-ptp"]);
    let st = e.get("status");
    assert_eq!(st["clock"]["ptp_enabled"], false);
    assert_eq!(
        warnings(&st),
        ["PTP is off: it was turned off when EtherAudio started (--no-ptp)."]
    );
    for k in ["rx_sync", "tx_delay_req", "unmatched_delay_resp", "steps"] {
        assert_eq!(st["clock"]["ptp"][k], 0, "{k}");
    }
    assert!(e.terminate().success());
}
