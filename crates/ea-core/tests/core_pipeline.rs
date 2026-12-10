// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! End-to-end checks across modules, mimicking what the engine's TX, RX and
//! SAP threads do: play ring -> L24 -> RTP -> parse -> extend timestamp ->
//! rec ring, and SDP -> SAP -> SDP.

use ea_core::clock::{extend_rtp_ts, ClockAnchor};
use ea_core::l24::{self, Encoding};
use ea_core::ring::OwnedRing;
use ea_core::rtp::{self, RtpHeader, SeqEvent, SeqTracker, AES67_PAYLOAD_TYPE};
use ea_core::sap;
use ea_core::sdp::SdpStream;
use std::net::Ipv4Addr;

#[test]
fn tx_to_rx_through_rtp() {
    const FRAMES: usize = 48;
    const CH: usize = 8;
    const RX_LATENCY: u64 = 240;
    let play = OwnedRing::new(16_384, 64);
    let rec = OwnedRing::new(16_384, 64);
    let (play, rec) = (play.ring(), rec.ring());

    // PTP-era media time so timestamps wrap mod 2^32 during the test.
    let anchor = ClockAnchor::from_ptp_time(
        1_000_000_000,
        1_798_000_000_000_000_000,
        20_833.333_333_333_332,
        0,
    );
    let mut s = anchor.sample - anchor.sample % 48;
    // Advance until close to a 2^32 boundary of the RTP timestamp.
    s += ((1u64 << 32) - (s & 0xFFFF_FFFF)) / 48 * 48 - 48 * 50;

    // Driver: tone in channels 9..17 (first_channel 10, 1-based).
    let tone = |t: u64, ch: usize| ((t as f64 * 0.01 + ch as f64).sin() * 0.5) as f32;
    play.fill_with(s, 100 * FRAMES, 9, CH, tone);

    let mut tracker = SeqTracker::new();
    let mut seq: u16 = 65_500;
    let mut buf = [0u8; 1500];
    for p in 0..100u64 {
        let start = s + p * FRAMES as u64;
        let hdr = RtpHeader {
            marker: false,
            payload_type: AES67_PAYLOAD_TYPE,
            sequence: seq,
            timestamp: start as u32,
            ssrc: 0xA1B2_C3D4,
        };
        seq = seq.wrapping_add(1);
        let len = rtp::build_packet(&hdr, FRAMES * CH * 3, &mut buf, |payload| {
            l24::encode_l24_from_ring(&play, start, FRAMES, 9, CH, payload).unwrap();
        })
        .unwrap();
        if p == 42 {
            continue; // lost on the network
        }

        // RX side.
        let pkt = rtp::parse(&buf[..len]).unwrap();
        let ev = tracker.update(pkt.header.sequence);
        if p == 43 {
            assert_eq!(ev, SeqEvent::Gap(1));
        }
        let now_media = start + FRAMES as u64 + 30; // packet arrives a bit later
        let r = extend_rtp_ts(pkt.header.timestamp, now_media);
        assert_eq!(r, start);
        let frames =
            l24::decode_to_ring(pkt.payload, Encoding::L24, CH, &rec, r + RX_LATENCY, 0).unwrap();
        assert_eq!(frames, FRAMES);
    }
    assert_eq!(tracker.lost(), 1);
    assert_eq!(tracker.received(), 99);

    for p in 0..100u64 {
        for f in 0..FRAMES as u64 {
            let t = s + p * FRAMES as u64 + f;
            for c in 0..CH {
                let got = rec.read_sample(t + RX_LATENCY, c);
                if p == 42 {
                    assert_eq!(got, 0.0);
                } else {
                    let want = tone(t, 9 + c);
                    assert!(
                        (got - want).abs() <= 0.5 / 8_388_608.0 + 1e-9,
                        "t={t} c={c}"
                    );
                }
            }
        }
    }
}

#[test]
fn sdp_over_sap() {
    let gm = [0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x12, 0x34, 0x56];
    let origin = Ipv4Addr::new(192, 168, 1, 20);
    let stream = SdpStream::aes67_tx(
        "studio 1-8",
        origin,
        ea_core::sdp::session_id_for("tx-1"),
        1,
        Ipv4Addr::new(239, 69, 20, 1),
        5004,
        8,
        gm,
        0,
    );
    let text = stream.generate();
    let hash = sap::msg_id_hash_for_sdp(&text);
    let pkt = sap::encode(false, hash, origin, &text);
    assert!(pkt.len() < 1400);

    let d = sap::decode(&pkt).unwrap();
    assert_eq!((d.origin, d.msg_id_hash, d.deletion), (origin, hash, false));
    let parsed = SdpStream::parse(d.sdp().unwrap()).unwrap();
    assert_eq!(parsed.raw, text);
    assert_eq!(
        SdpStream {
            raw: String::new(),
            ..parsed
        },
        stream
    );

    let del = sap::encode(true, hash, origin, &text);
    let d = sap::decode(&del).unwrap();
    assert!(d.deletion);
    assert_eq!(sap::msg_id_hash_for_sdp(d.sdp().unwrap()), hash);
}
