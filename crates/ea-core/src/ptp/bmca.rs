// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Best master clock algorithm (IEEE 1588-2008 9.3) for a single-port
//! ordinary clock: the dataset comparison algorithm (9.3.4, Figures 27/28)
//! and the foreign master table with qualification (9.3.2.4.4/9.5.3) and
//! announce receipt timeout (9.2.6.11).

use std::cmp::Ordering;
use std::net::Ipv4Addr;

use super::msg::{Announce, Header};
use super::{log_interval_ns, ClockIdentity, ClockQuality, PortIdentity};

/// FOREIGN_MASTER_THRESHOLD: announces needed within the window.
pub const FOREIGN_MASTER_THRESHOLD: usize = 2;
/// FOREIGN_MASTER_TIME_WINDOW, in announce intervals.
pub const FOREIGN_MASTER_TIME_WINDOW: u64 = 4;
/// announceReceiptTimeout, in announce intervals.
pub const ANNOUNCE_RECEIPT_TIMEOUT: u64 = 3;
/// Announce interval assumed when a foreign master's is unspecified/invalid.
pub const DEFAULT_ANNOUNCE_INTERVAL_NS: u64 = 1_000_000_000;
/// Maximum number of foreign masters tracked.
pub const FOREIGN_MASTER_CAPACITY: usize = 16;

/// The data compared by BMCA: a grandmaster's attributes plus the topology
/// information (stepsRemoved, sender and receiver port identities).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BmcaDataset {
    pub gm_priority1: u8,
    pub gm_identity: ClockIdentity,
    pub gm_quality: ClockQuality,
    pub gm_priority2: u8,
    pub steps_removed: u16,
    /// sourcePortIdentity of the Announce (our own port identity for D0).
    pub sender: PortIdentity,
    /// Identity of the port that received the Announce (ours).
    pub receiver: PortIdentity,
}

impl BmcaDataset {
    /// Dataset of a received Announce as seen by our port `receiver`.
    pub fn from_announce(header: &Header, announce: &Announce, receiver: PortIdentity) -> Self {
        BmcaDataset {
            gm_priority1: announce.gm_priority1,
            gm_identity: announce.gm_identity,
            gm_quality: announce.gm_clock_quality,
            gm_priority2: announce.gm_priority2,
            steps_removed: announce.steps_removed,
            sender: header.source_port_identity,
            receiver,
        }
    }

    /// D0: our own defaultDS as a comparison dataset (stepsRemoved 0).
    pub fn local(priority1: u8, quality: ClockQuality, priority2: u8, port: PortIdentity) -> Self {
        BmcaDataset {
            gm_priority1: priority1,
            gm_identity: port.clock_identity,
            gm_quality: quality,
            gm_priority2: priority2,
            steps_removed: 0,
            sender: port,
            receiver: port,
        }
    }
}

/// Result of comparing dataset A with dataset B (1588 Figure 27).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    ABetter,
    ABetterByTopology,
    BBetter,
    BBetterByTopology,
    /// Receiver and sender identities are equal (message from ourselves).
    Error1,
    /// The datasets are identical (duplicate message).
    Error2,
}

impl Comparison {
    /// A is better, by attributes or by topology.
    pub fn a_wins(self) -> bool {
        matches!(self, Comparison::ABetter | Comparison::ABetterByTopology)
    }
    /// B is better, by attributes or by topology.
    pub fn b_wins(self) -> bool {
        matches!(self, Comparison::BBetter | Comparison::BBetterByTopology)
    }
}

fn by_lower<T: Ord>(a: T, b: T) -> Option<Comparison> {
    match a.cmp(&b) {
        Ordering::Less => Some(Comparison::ABetter),
        Ordering::Greater => Some(Comparison::BBetter),
        Ordering::Equal => None,
    }
}

/// The 1588-2008 dataset comparison algorithm (9.3.4).
pub fn compare_datasets(a: &BmcaDataset, b: &BmcaDataset) -> Comparison {
    if a.gm_identity != b.gm_identity {
        // Figure 27, left: compare grandmaster attributes, lower is better.
        return by_lower(a.gm_priority1, b.gm_priority1)
            .or_else(|| by_lower(a.gm_quality.clock_class, b.gm_quality.clock_class))
            .or_else(|| by_lower(a.gm_quality.clock_accuracy, b.gm_quality.clock_accuracy))
            .or_else(|| {
                by_lower(
                    a.gm_quality.offset_scaled_log_variance,
                    b.gm_quality.offset_scaled_log_variance,
                )
            })
            .or_else(|| by_lower(a.gm_priority2, b.gm_priority2))
            .or_else(|| by_lower(a.gm_identity, b.gm_identity))
            .expect("identities differ");
    }
    // Same grandmaster: Figure 28 (topology).
    let (sa, sb) = (a.steps_removed as u32, b.steps_removed as u32);
    if sa > sb + 1 {
        return Comparison::BBetter;
    }
    if sb > sa + 1 {
        return Comparison::ABetter;
    }
    if sa > sb {
        return match a.receiver.cmp(&a.sender) {
            Ordering::Less => Comparison::BBetter,
            Ordering::Greater => Comparison::BBetterByTopology,
            Ordering::Equal => Comparison::Error1,
        };
    }
    if sb > sa {
        return match b.receiver.cmp(&b.sender) {
            Ordering::Less => Comparison::ABetter,
            Ordering::Greater => Comparison::ABetterByTopology,
            Ordering::Equal => Comparison::Error1,
        };
    }
    match a.sender.cmp(&b.sender) {
        Ordering::Less => Comparison::ABetterByTopology,
        Ordering::Greater => Comparison::BBetterByTopology,
        Ordering::Equal => match a.receiver.port_number.cmp(&b.receiver.port_number) {
            Ordering::Less => Comparison::ABetterByTopology,
            Ordering::Greater => Comparison::BBetterByTopology,
            Ordering::Equal => Comparison::Error2,
        },
    }
}

/// One foreign master record.
#[derive(Clone, Debug)]
pub struct ForeignMaster {
    /// sourcePortIdentity of its Announces.
    pub port_identity: PortIdentity,
    /// Header of the most recent Announce.
    pub header: Header,
    /// Body of the most recent Announce.
    pub announce: Announce,
    /// Source IP of the most recent Announce, if known.
    pub src_ip: Option<Ipv4Addr>,
    /// Host ns of the most recent Announce.
    pub last_rx_host_ns: u64,
    /// Receive times of recent Announces (ring, newest at `rx_head - 1`).
    rx_times: [u64; FOREIGN_MASTER_THRESHOLD + 2],
    rx_count: usize,
    rx_head: usize,
}

impl ForeignMaster {
    /// The master's announce interval (from its logMessageInterval).
    pub fn announce_interval_ns(&self) -> u64 {
        log_interval_ns(self.header.log_message_interval).unwrap_or(DEFAULT_ANNOUNCE_INTERVAL_NS)
    }

    /// Number of Announces received within the qualification window ending at `now`.
    pub fn announces_in_window(&self, now_host_ns: u64) -> usize {
        let window = FOREIGN_MASTER_TIME_WINDOW * self.announce_interval_ns();
        let n = self.rx_count.min(self.rx_times.len());
        self.rx_times[..n]
            .iter()
            .filter(|&&t| now_host_ns.saturating_sub(t) <= window)
            .count()
    }

    /// Qualified: at least FOREIGN_MASTER_THRESHOLD Announces within
    /// FOREIGN_MASTER_TIME_WINDOW announce intervals.
    pub fn is_qualified(&self, now_host_ns: u64) -> bool {
        self.announces_in_window(now_host_ns) >= FOREIGN_MASTER_THRESHOLD
    }

    /// Announce receipt timeout expired (no Announce for 3 intervals).
    pub fn is_timed_out(&self, now_host_ns: u64) -> bool {
        now_host_ns.saturating_sub(self.last_rx_host_ns)
            > ANNOUNCE_RECEIPT_TIMEOUT * self.announce_interval_ns()
    }

    /// BMCA dataset as seen by our port `receiver`.
    pub fn dataset(&self, receiver: PortIdentity) -> BmcaDataset {
        BmcaDataset::from_announce(&self.header, &self.announce, receiver)
    }
}

/// Table of foreign masters heard on one port.
#[derive(Clone, Debug, Default)]
pub struct ForeignMasterTable {
    entries: Vec<ForeignMaster>,
}

impl ForeignMasterTable {
    /// Empty table (capacity [`FOREIGN_MASTER_CAPACITY`]).
    pub fn new() -> Self {
        ForeignMasterTable {
            entries: Vec::with_capacity(FOREIGN_MASTER_CAPACITY),
        }
    }

    /// Record an Announce. When the table is full, the stalest entry is replaced.
    pub fn record(
        &mut self,
        header: &Header,
        announce: &Announce,
        src_ip: Option<Ipv4Addr>,
        rx_host_ns: u64,
    ) {
        let id = header.source_port_identity;
        let idx = match self.entries.iter().position(|e| e.port_identity == id) {
            Some(i) => i,
            None => {
                let fm = ForeignMaster {
                    port_identity: id,
                    header: *header,
                    announce: *announce,
                    src_ip,
                    last_rx_host_ns: rx_host_ns,
                    rx_times: [0; FOREIGN_MASTER_THRESHOLD + 2],
                    rx_count: 0,
                    rx_head: 0,
                };
                if self.entries.len() < FOREIGN_MASTER_CAPACITY {
                    self.entries.push(fm);
                    self.entries.len() - 1
                } else {
                    let (i, _) = self
                        .entries
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, e)| e.last_rx_host_ns)
                        .expect("table is full, so non-empty");
                    self.entries[i] = fm;
                    i
                }
            }
        };
        let e = &mut self.entries[idx];
        e.header = *header;
        e.announce = *announce;
        if src_ip.is_some() {
            e.src_ip = src_ip;
        }
        e.last_rx_host_ns = rx_host_ns;
        let len = e.rx_times.len();
        e.rx_times[e.rx_head] = rx_host_ns;
        e.rx_head = (e.rx_head + 1) % len;
        e.rx_count = (e.rx_count + 1).min(len);
    }

    /// Remove entries whose announce receipt timeout expired. Returns the
    /// number removed.
    pub fn expire(&mut self, now_host_ns: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| !e.is_timed_out(now_host_ns));
        before - self.entries.len()
    }

    /// Remove one entry.
    pub fn remove(&mut self, id: &PortIdentity) {
        self.entries.retain(|e| e.port_identity != *id);
    }

    /// Remove all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Look up an entry.
    pub fn get(&self, id: &PortIdentity) -> Option<&ForeignMaster> {
        self.entries.iter().find(|e| e.port_identity == *id)
    }

    /// All entries (qualified or not).
    pub fn entries(&self) -> &[ForeignMaster] {
        &self.entries
    }

    /// Erbest: the best qualified, not timed-out foreign master.
    pub fn best(&self, now_host_ns: u64, receiver: PortIdentity) -> Option<&ForeignMaster> {
        self.entries
            .iter()
            .filter(|e| e.is_qualified(now_host_ns) && !e.is_timed_out(now_host_ns))
            .fold(None, |best: Option<&ForeignMaster>, e| match best {
                None => Some(e),
                Some(b) => {
                    if compare_datasets(&e.dataset(receiver), &b.dataset(receiver)).a_wins() {
                        Some(e)
                    } else {
                        Some(b)
                    }
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ptp::msg::MessageType;
    use crate::ptp::time::PtpTime;

    fn cid(last: u8) -> ClockIdentity {
        ClockIdentity([0, 0, 0, 0xFF, 0xFE, 0, 0, last])
    }

    fn ds(p1: u8, class: u8, p2: u8, gm: u8) -> BmcaDataset {
        BmcaDataset {
            gm_priority1: p1,
            gm_identity: cid(gm),
            gm_quality: ClockQuality {
                clock_class: class,
                clock_accuracy: 0xFE,
                offset_scaled_log_variance: 0xFFFF,
            },
            gm_priority2: p2,
            steps_removed: 0,
            sender: PortIdentity::new(cid(gm), 1),
            receiver: PortIdentity::new(cid(100), 1),
        }
    }

    #[test]
    fn attribute_order() {
        // priority1 dominates everything.
        assert_eq!(
            compare_datasets(&ds(128, 248, 250, 9), &ds(250, 6, 1, 1)),
            Comparison::ABetter
        );
        // then clockClass
        assert_eq!(
            compare_datasets(&ds(128, 248, 1, 1), &ds(128, 6, 250, 9)),
            Comparison::BBetter
        );
        // then accuracy
        let mut a = ds(128, 6, 128, 9);
        let b = ds(128, 6, 128, 1);
        a.gm_quality.clock_accuracy = 0x20;
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetter);
        // then variance
        let mut a = ds(128, 6, 128, 9);
        a.gm_quality.offset_scaled_log_variance = 0x4000;
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetter);
        // then priority2
        assert_eq!(
            compare_datasets(&ds(128, 6, 127, 9), &b),
            Comparison::ABetter
        );
        // then identity
        assert_eq!(
            compare_datasets(&ds(128, 6, 128, 2), &b),
            Comparison::BBetter
        );
    }

    #[test]
    fn dante_like_gm_beats_etheraudio_defaults() {
        let us = PortIdentity::new(cid(1), 1);
        let d0 = BmcaDataset::local(250, ClockQuality::ETHERAUDIO_DEFAULT, 250, us);
        let mut dante = ds(128, 248, 128, 200);
        dante.gm_quality = ClockQuality::ETHERAUDIO_DEFAULT;
        assert!(compare_datasets(&dante, &d0).a_wins());
        assert!(compare_datasets(&d0, &dante).b_wins());
    }

    #[test]
    fn two_etheraudio_defaults_tie_break_on_identity() {
        let a = BmcaDataset::local(
            250,
            ClockQuality::ETHERAUDIO_DEFAULT,
            250,
            PortIdentity::new(cid(1), 1),
        );
        let b = BmcaDataset::local(
            250,
            ClockQuality::ETHERAUDIO_DEFAULT,
            250,
            PortIdentity::new(cid(2), 1),
        );
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetter);
        assert_eq!(compare_datasets(&b, &a), Comparison::BBetter);
    }

    #[test]
    fn same_gm_steps_removed() {
        let mut a = ds(128, 6, 128, 7);
        let mut b = ds(128, 6, 128, 7);
        a.steps_removed = 1;
        b.steps_removed = 3;
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetter);
        assert_eq!(compare_datasets(&b, &a), Comparison::BBetter);
        // Within one step: receiver vs sender of the one further away.
        // b (3) is one step further than a (2); b.receiver (100) > b.sender (7).
        a.steps_removed = 2;
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetterByTopology);
        assert_eq!(compare_datasets(&b, &a), Comparison::BBetterByTopology);
        a.sender = PortIdentity::new(cid(50), 1);
        a.receiver = PortIdentity::new(cid(100), 1); // receiver > sender
        b.steps_removed = 1;
        // a further away; receiver(100) > sender(50) => B better by topology
        assert_eq!(compare_datasets(&a, &b), Comparison::BBetterByTopology);
        a.sender = PortIdentity::new(cid(150), 1); // receiver < sender
        assert_eq!(compare_datasets(&a, &b), Comparison::BBetter);
        a.sender = a.receiver;
        assert_eq!(compare_datasets(&a, &b), Comparison::Error1);
    }

    #[test]
    fn same_gm_equal_steps_sender_tiebreak() {
        let mut a = ds(128, 6, 128, 7);
        let mut b = ds(128, 6, 128, 7);
        a.steps_removed = 2;
        b.steps_removed = 2;
        a.sender = PortIdentity::new(cid(10), 1);
        b.sender = PortIdentity::new(cid(11), 1);
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetterByTopology);
        assert_eq!(compare_datasets(&b, &a), Comparison::BBetterByTopology);
        b.sender = a.sender;
        assert_eq!(compare_datasets(&a, &b), Comparison::Error2);
        b.receiver.port_number = 2;
        assert_eq!(compare_datasets(&a, &b), Comparison::ABetterByTopology);
    }

    fn announce_from(gm: u8, p1: u8, log_interval: i8) -> (Header, Announce) {
        let pid = PortIdentity::new(cid(gm), 1);
        let h = Header::new(MessageType::Announce, 0, pid, 0, log_interval);
        let a = Announce {
            origin_timestamp: PtpTime::ZERO,
            current_utc_offset: 37,
            gm_priority1: p1,
            gm_clock_quality: ClockQuality::ETHERAUDIO_DEFAULT,
            gm_priority2: 128,
            gm_identity: cid(gm),
            steps_removed: 0,
            time_source: 0xA0,
        };
        (h, a)
    }

    const S: u64 = 1_000_000_000;

    #[test]
    fn qualification_needs_two_announces_in_four_intervals() {
        let me = PortIdentity::new(cid(100), 1);
        let mut t = ForeignMasterTable::new();
        let (h, a) = announce_from(5, 128, 0);
        t.record(&h, &a, None, 10 * S);
        assert!(t.best(10 * S, me).is_none(), "one announce is not enough");
        t.record(&h, &a, None, 11 * S);
        assert_eq!(
            t.best(11 * S, me).unwrap().port_identity,
            h.source_port_identity
        );
        // Two announces 5 s apart (window is 4 s) do not qualify.
        let mut t = ForeignMasterTable::new();
        t.record(&h, &a, None, 10 * S);
        t.record(&h, &a, None, 15 * S);
        assert!(t.best(15 * S, me).is_none());
        t.record(&h, &a, None, 16 * S);
        assert!(t.best(16 * S, me).is_some());
    }

    #[test]
    fn announce_receipt_timeout_and_expiry() {
        let me = PortIdentity::new(cid(100), 1);
        let mut t = ForeignMasterTable::new();
        let (h, a) = announce_from(5, 128, 1); // 2 s interval
        t.record(&h, &a, Some(Ipv4Addr::new(10, 0, 0, 5)), 0);
        t.record(&h, &a, None, 2 * S);
        let e = t.get(&h.source_port_identity).unwrap();
        assert_eq!(e.src_ip, Some(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(!e.is_timed_out(8 * S));
        assert!(e.is_timed_out(8 * S + 1));
        assert_eq!(t.expire(8 * S), 0);
        assert_eq!(t.expire(8 * S + 1), 1);
        assert!(t.best(8 * S + 1, me).is_none());
    }

    #[test]
    fn best_picks_lowest_priority1() {
        let me = PortIdentity::new(cid(100), 1);
        let mut t = ForeignMasterTable::new();
        for (gm, p1) in [(1u8, 250u8), (2, 128), (3, 200)] {
            let (h, a) = announce_from(gm, p1, 0);
            t.record(&h, &a, None, 0);
            t.record(&h, &a, None, S);
        }
        assert_eq!(t.best(S, me).unwrap().announce.gm_identity, cid(2));
        t.remove(&PortIdentity::new(cid(2), 1));
        assert_eq!(t.best(S, me).unwrap().announce.gm_identity, cid(3));
        t.clear();
        assert!(t.entries().is_empty());
    }

    #[test]
    fn table_capacity_replaces_stalest() {
        let mut t = ForeignMasterTable::new();
        for i in 0..(FOREIGN_MASTER_CAPACITY as u8 + 3) {
            let (h, a) = announce_from(i, 128, 0);
            t.record(&h, &a, None, i as u64 * S);
        }
        assert_eq!(t.entries().len(), FOREIGN_MASTER_CAPACITY);
        assert!(t.get(&PortIdentity::new(cid(0), 1)).is_none());
        assert!(t
            .get(&PortIdentity::new(
                cid(FOREIGN_MASTER_CAPACITY as u8 + 2),
                1
            ))
            .is_some());
    }
}
