// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! POSIX shared memory: engine creates, a client opens, both see each
//! other's writes through separate mappings.

#![cfg(unix)]

use ea_core::clock::{ClockAnchor, NOMINAL_NS_PER_SAMPLE};
use ea_core::shm::*;
use std::sync::atomic::Ordering;

fn unique_name(tag: &str) -> String {
    format!("/ea-t{}-{}", std::process::id() % 100_000, tag)
}

#[test]
fn create_open_share() {
    let name = unique_name("a");
    let engine = PosixShm::create(&name, 0xFEED_F00D, 64, 64, 240, 240).expect("create");
    assert_eq!(engine.name(), name);
    engine.validate().unwrap();

    let client = PosixShm::open(&name).expect("open");
    assert_ne!(engine.as_ptr(), client.as_ptr(), "separate mappings");
    assert_eq!(
        client.header().engine_instance.load(Ordering::Relaxed),
        0xFEED_F00D
    );

    // Clock via seqlock across mappings.
    let a = ClockAnchor::new(5_000, 48_000, NOMINAL_NS_PER_SAMPLE, 2);
    engine.header().write_clock(&a);
    assert_eq!(client.header().read_clock(SEQLOCK_RT_MAX_RETRIES), Some(a));

    // Driver writes play ring + written_until; engine sees it.
    client.play_ring().write_interleaved(
        16_380,
        &[0.5, -0.5, 0.25, -0.25, 0.125, -0.125, 1.0, -1.0],
        2,
        10,
    );
    client
        .header()
        .play_written_until
        .fetch_max(16_384, Ordering::Release);
    assert_eq!(
        engine.header().play_written_until.load(Ordering::Acquire),
        16_384
    );
    assert_eq!(engine.play_ring().read_sample(16_383, 11), -1.0);
    assert_eq!(engine.play_ring().read_sample(16_380, 10), 0.5);

    // Engine writes rec ring; client reads it.
    engine.rec_ring().write_sample(7, 63, 0.75);
    assert_eq!(client.rec_ring().read_sample(7, 63), 0.75);

    drop(client);
    PosixShm::unlink(&name).unwrap();
    // Name gone, existing mapping still valid.
    assert!(PosixShm::open(&name).is_err());
    engine.validate().unwrap();
}

#[test]
fn recreate_replaces_stale_region() {
    let name = unique_name("b");
    let first = PosixShm::create(&name, 1, 64, 64, 240, 240).unwrap();
    first.rec_ring().write_sample(0, 0, 0.5);
    let second = PosixShm::create(&name, 2, 8, 4, 240, 240).unwrap();
    let client = PosixShm::open(&name).unwrap();
    assert_eq!(client.header().engine_instance.load(Ordering::Relaxed), 2);
    // The new region has its own (smaller) geometry; the client maps it whole.
    // macOS rounds POSIX shm objects up to 16 KiB pages, so the object can
    // be larger than the region; the view is still exactly the region.
    assert_eq!(client.geometry(), (8, 4));
    assert_eq!(
        client.header().total_size.load(Ordering::Relaxed),
        total_size(8, 4) as u64
    );
    assert!(client.len() >= total_size(8, 4));
    assert_eq!(client.len(), total_size(8, 4), "view uses total_size");
    assert_eq!(client.rec_ring().read_sample(0, 0), 0.0);
    // The old mapping still works but is detached from the name.
    assert_eq!(first.rec_ring().read_sample(0, 0), 0.5);
    drop((first, second, client));
    PosixShm::unlink(&name).unwrap();
}

#[test]
fn open_rejects_bad_regions() {
    assert!(matches!(
        PosixShm::open("no-slash"),
        Err(ShmError::InvalidName)
    ));
    assert!(matches!(PosixShm::open("/a/b"), Err(ShmError::InvalidName)));
    assert!(matches!(
        PosixShm::open("/this-name-is-much-too-long-for-macos"),
        Err(ShmError::InvalidName)
    ));
    assert!(matches!(
        PosixShm::open(&unique_name("missing")),
        Err(ShmError::Os { .. })
    ));

    // Corrupt magic -> open fails with BadMagic.
    let name = unique_name("c");
    let engine = PosixShm::create(&name, 3, 64, 64, 240, 240).unwrap();
    engine.header().magic.store(0, Ordering::Release);
    assert!(matches!(PosixShm::open(&name), Err(ShmError::BadMagic(0))));
    engine.header().magic.store(EA_SHM_MAGIC, Ordering::Release);
    assert!(PosixShm::open(&name).is_ok());
    drop(engine);
    PosixShm::unlink(&name).unwrap();
    // Unlinking a missing name is fine.
    PosixShm::unlink(&name).unwrap();
}

#[test]
fn reinit_through_view_mut() {
    let name = unique_name("d");
    let mut engine = PosixShm::create(&name, 4, 64, 64, 240, 240).unwrap();
    engine
        .header()
        .engine_state
        .store(ENGINE_STATE_PTP_LOCKED, Ordering::Release);
    engine.play_ring().write_sample(1, 1, 1.0);
    engine.view_mut().init_header(5, 64, 64, 480, 0);
    assert_eq!(
        engine.header().engine_state.load(Ordering::Acquire),
        ENGINE_STATE_STOPPED
    );
    assert_eq!(engine.header().engine_instance.load(Ordering::Acquire), 5);
    assert_eq!(engine.play_ring().read_sample(1, 1), 0.0);
    assert_eq!(engine.header().rec_latency_frames(), 480);
    assert_eq!(engine.header().play_latency_frames(), 0);
    drop(engine);
    PosixShm::unlink(&name).unwrap();
}

/// SPEC 3.3 / 13.5: a region of any shape is created with its counts, a
/// client derives the geometry from the header, and both rings are shared.
#[test]
fn shapes_and_driver_fields_across_mappings() {
    for (p, r) in [(1u32, 1u32), (8, 4), (128, 32), (256, 256)] {
        let name = unique_name(&format!("s{p}x{r}"));
        let engine = PosixShm::create(&name, 0x77, p, r, 480, 96).unwrap();
        assert_eq!(engine.len(), total_size(p, r));
        let client = PosixShm::open(&name).unwrap();
        assert_eq!(client.geometry(), (p, r));
        assert_eq!(client.header().rec_latency_frames(), 480);
        assert_eq!(client.header().play_latency_frames(), 96);
        assert_eq!(client.header().safety_offset_frames(), EA_IO_SAFETY_FRAMES);
        // Last channel of each ring, across mappings.
        client
            .play_ring()
            .write_sample(16_383, p as usize - 1, 0.25);
        assert_eq!(engine.play_ring().read_sample(16_383, p as usize - 1), 0.25);
        engine.rec_ring().write_sample(16_383, r as usize - 1, -0.5);
        assert_eq!(client.rec_ring().read_sample(16_383, r as usize - 1), -0.5);
        // Driver report written by the client is seen by the engine.
        client.header().write_driver_applied(p, r, 480, 96, false);
        let rep = engine.header().driver_report();
        assert!(rep.reported() && !rep.change_pending());
        assert_eq!((rep.channels_play, rep.channels_rec), (p, r));
        drop((engine, client));
        PosixShm::unlink(&name).unwrap();
    }
    // Invalid counts are refused before anything is created.
    let name = unique_name("bad");
    assert!(matches!(
        PosixShm::create(&name, 1, 0, 64, 240, 240),
        Err(ShmError::Layout("channels_play"))
    ));
    assert!(matches!(
        PosixShm::create(&name, 1, 64, 257, 240, 240),
        Err(ShmError::Layout("channels_rec"))
    ));
    assert!(PosixShm::open(&name).is_err());
}

/// A v1 region (version 1, fixed 64 x 64) is refused by a v2 client.
#[test]
fn open_refuses_a_v1_region() {
    let name = unique_name("v1");
    let engine = PosixShm::create(&name, 9, 64, 64, 240, 240).unwrap();
    engine.header().version.store(1, Ordering::Relaxed);
    assert!(matches!(
        PosixShm::open(&name),
        Err(ShmError::BadVersion(1))
    ));
    drop(engine);
    PosixShm::unlink(&name).unwrap();
}
