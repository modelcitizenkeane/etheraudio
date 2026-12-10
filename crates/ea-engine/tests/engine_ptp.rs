// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! PTP between two engines on loopback: A in leader mode, B in follower
//! mode. Needs UDP ports 319/320 (root on Linux); skipped otherwise.

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{base_config, EngineProc};
use ea_core::hostclock;

fn can_bind_ptp_ports() -> bool {
    let try_bind = |port| {
        let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).ok()?;
        s.set_reuse_address(true).ok()?;
        s.set_reuse_port(true).ok()?;
        let addr: std::net::SocketAddr = ([0, 0, 0, 0], port).into();
        s.bind(&addr.into()).ok()
    };
    try_bind(319).is_some() && try_bind(320).is_some()
}

#[test]
fn leader_and_follower_lock_on_loopback() {
    if !can_bind_ptp_ports() {
        eprintln!("SKIPPED: cannot bind UDP 319/320 (needs root); PTP loopback test not run");
        return;
    }
    let mut a = EngineProc::start("ptp-leader", base_config("leader"), &[]);
    let mut b = EngineProc::start("ptp-follower", base_config("follower"), &[]);

    let sa = a.get("status");
    assert_eq!(sa["clock"]["ptp_enabled"], true, "{sa}");
    let a_identity = sa["clock"]["identity"].as_str().unwrap().to_owned();

    let locked = b.wait_for(Duration::from_secs(25), |b| {
        let st = b.get("status");
        (st["clock"]["locked"] == true).then_some(st)
    });
    let sb = locked.unwrap_or_else(|| panic!("follower never locked: {}", b.get("status")));
    assert_eq!(sb["clock"]["role"], "follower");
    assert_eq!(sb["clock"]["gm_identity"], a_identity.as_str());
    let sa = a.get("status");
    assert_eq!(sa["clock"]["role"], "leader");
    assert_eq!(sa["clock"]["locked"], true);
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

    assert!(b.terminate().success());
    assert!(a.terminate().success());
}
