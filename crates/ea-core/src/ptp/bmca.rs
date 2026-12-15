// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Best master clock algorithm (IEEE 1588-2008 9.3) for a single-port
//! ordinary clock: the dataset comparison algorithm (9.3.4, Figures 27/28)
//! and the foreign master table with qualification (9.3.2.4.4/9.3.2.5) and
//! announce receipt timeout (9.2.6.11).
//!
//! Only distinct Announces count toward qualification: a repeated
//! sequenceId (a duplicate from a network loop or mirror port) or an older
//! one (reordered) is not counted and does not overwrite the stored dataset.
//!
//! Deliberate extension (1588-2008 7.7.3.1 and 7.7.2.2): the qualification
//! window and the receipt timeout are measured in the *foreign master's*
//! announce interval (from its logMessageInterval), not in our own portDS
//! value. In a uniform domain (7.7.2.2) the two are the same; a master with
//! another interval is still qualified and timed out correctly instead of
//! being dropped. Nothing on the wire changes.

use std::cmp::Ordering;
use std::net::Ipv4Addr;

use super::msg::{Announce, Header};
use super::{log_interval_ns, ClockIdentity, ClockQuality, PortIdentity};

/// FOREIGN_MASTER_THRESHOLD: announces needed within the window.
pub const FOREIGN_MASTER_THRESHOLD: usize = 2;
/// FOREIGN_MASTER_TIME_WINDOW, in announce intervals.
pub const FOREIGN_MASTER_TIME_WINDOW: u64 = 4;
/// announceReceiptTimeout, in announce intervals: the default (1588-2008
/// 8.2.5.4.5, AES67-2018 Annex A default 3). The port's value is set with
/// [`ForeignMasterTable::set_receipt_timeout`] (config
/// `ptp.announce_receipt_timeout`, 2..=10).
pub const ANNOUNCE_RECEIPT_TIMEOUT: u64 = 3;
/// Out-of-order window for Announce sequence ids: an Announce whose
/// sequenceId is up to this many behind the newest one accepted from the
/// same port is old (reordered or duplicated by the network) and is not
/// counted. Further behind means the master restarted its counter, and the
/// Announce counts as new.
pub const ANNOUNCE_SEQ_REORDER_WINDOW: u16 = 16;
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
    /// sequenceId of the most recent Announce counted.
    pub last_sequence_id: u16,
    /// announceReceiptTimeout in announce intervals (the port's value).
    receipt_timeout: u64,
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

    /// Announce receipt timeout expired: no Announce for announceReceiptTimeout
    /// (default 3) of the master's announce intervals.
    pub fn is_timed_out(&self, now_host_ns: u64) -> bool {
        now_host_ns.saturating_sub(self.last_rx_host_ns) > self.receipt_timeout_ns()
    }

    /// The announce receipt timeout of this master, in ns.
    pub fn receipt_timeout_ns(&self) -> u64 {
        self.receipt_timeout
            .saturating_mul(self.announce_interval_ns())
    }

    /// BMCA dataset as seen by our port `receiver`.
    pub fn dataset(&self, receiver: PortIdentity) -> BmcaDataset {
        BmcaDataset::from_announce(&self.header, &self.announce, receiver)
    }
}

/// What [`ForeignMasterTable::record`] did with an Announce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    /// Counted toward qualification; the stored dataset is updated.
    Recorded,
    /// Same sequenceId as the last Announce counted from that port: a
    /// duplicate (network loop, mirror port). Not counted, nothing changed
    /// (1588-2008 9.3.2.5 counts distinct Announce messages).
    Duplicate,
    /// An older sequenceId (within [`ANNOUNCE_SEQ_REORDER_WINDOW`]): arrived
    /// out of order. Not counted and does not overwrite newer data.
    Stale,
}

/// Table of foreign masters heard on one port.
#[derive(Clone, Debug)]
pub struct ForeignMasterTable {
    entries: Vec<ForeignMaster>,
    receipt_timeout: u64,
}

impl Default for ForeignMasterTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ForeignMasterTable {
    /// Empty table (capacity [`FOREIGN_MASTER_CAPACITY`], announceReceiptTimeout
    /// [`ANNOUNCE_RECEIPT_TIMEOUT`]).
    pub fn new() -> Self {
        ForeignMasterTable {
            entries: Vec::with_capacity(FOREIGN_MASTER_CAPACITY),
            receipt_timeout: ANNOUNCE_RECEIPT_TIMEOUT,
        }
    }

    /// Sets announceReceiptTimeout (in announce intervals, at least 1) for
    /// every entry, present and future.
    pub fn set_receipt_timeout(&mut self, intervals: u8) {
        self.receipt_timeout = u64::from(intervals.max(1));
        for e in &mut self.entries {
            e.receipt_timeout = self.receipt_timeout;
        }
    }

    /// announceReceiptTimeout in announce intervals.
    pub fn receipt_timeout(&self) -> u64 {
        self.receipt_timeout
    }

    /// Record an Announce. When the table is full, the stalest entry is
    /// replaced. A duplicate or older sequenceId from a known port is not
    /// counted and changes nothing (see [`RecordOutcome`]).
    pub fn record(
        &mut self,
        header: &Header,
        announce: &Announce,
        src_ip: Option<Ipv4Addr>,
        rx_host_ns: u64,
    ) -> RecordOutcome {
        let id = header.source_port_identity;
        let idx = match self.entries.iter().position(|e| e.port_identity == id) {
            Some(i) => {
                // Distance from the newest id counted, mod 2^16 (65535 -> 0 is +1).
                let d = header
                    .sequence_id
                    .wrapping_sub(self.entries[i].last_sequence_id) as i16;
                if d == 0 {
                    return RecordOutcome::Duplicate;
                }
                if d < 0 && d >= -(ANNOUNCE_SEQ_REORDER_WINDOW as i16) {
                    return RecordOutcome::Stale;
                }
                i
            }
            None => {
                let fm = ForeignMaster {
                    port_identity: id,
                    header: *header,
                    announce: *announce,
                    src_ip,
                    last_rx_host_ns: rx_host_ns,
                    last_sequence_id: header.sequence_id,
                    receipt_timeout: self.receipt_timeout,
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
        e.last_sequence_id = header.sequence_id;
        let len = e.rx_times.len();
        e.rx_times[e.rx_head] = rx_host_ns;
        e.rx_head = (e.rx_head + 1) % len;
        e.rx_count = (e.rx_count + 1).min(len);
        RecordOutcome::Recorded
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

    /// Records `a` with sequenceId `seq`.
    fn rec(
        t: &mut ForeignMasterTable,
        h: &Header,
        a: &Announce,
        seq: u16,
        at: u64,
    ) -> RecordOutcome {
        let mut h = *h;
        h.sequence_id = seq;
        t.record(&h, a, None, at)
    }

    const S: u64 = 1_000_000_000;

    /// 1588-2008 9.3.4 Figures 27 and 28, one row per decision: each
    /// grandmaster attribute in order (lower wins), then every topology
    /// branch for the same grandmaster, including ERROR-1 and ERROR-2.
    #[test]
    fn dataset_comparison_table() {
        use Comparison::*;
        let base = ds(128, 6, 128, 7);
        let pid = |c: u8, port: u16| PortIdentity::new(cid(c), port);
        let with = |f: &dyn Fn(&mut BmcaDataset)| {
            let mut d = base;
            f(&mut d);
            d
        };
        // (row, A, B, expected A-vs-B)
        let rows: Vec<(&str, BmcaDataset, BmcaDataset, Comparison)> = vec![
            // Figure 27: different grandmasters.
            (
                "priority1 lower wins (over every later attribute)",
                with(&|d| {
                    d.gm_priority1 = 127;
                    d.gm_quality.clock_class = 255;
                    d.gm_identity = cid(200);
                }),
                ds(128, 6, 1, 1),
                ABetter,
            ),
            (
                "priority1 higher loses",
                with(&|d| d.gm_priority1 = 129),
                ds(128, 6, 128, 1),
                BBetter,
            ),
            (
                "clockClass lower wins",
                with(&|d| {
                    d.gm_quality.clock_class = 5;
                    d.gm_identity = cid(200);
                }),
                ds(128, 6, 1, 1),
                ABetter,
            ),
            (
                "clockClass higher loses",
                with(&|d| d.gm_quality.clock_class = 7),
                ds(128, 6, 128, 200),
                BBetter,
            ),
            (
                "clockAccuracy lower wins",
                with(&|d| {
                    d.gm_quality.clock_accuracy = 0x20;
                    d.gm_identity = cid(200);
                }),
                ds(128, 6, 1, 1),
                ABetter,
            ),
            (
                "offsetScaledLogVariance lower wins",
                with(&|d| {
                    d.gm_quality.offset_scaled_log_variance = 0x4000;
                    d.gm_identity = cid(200);
                }),
                ds(128, 6, 1, 1),
                ABetter,
            ),
            (
                "priority2 lower wins",
                with(&|d| {
                    d.gm_priority2 = 127;
                    d.gm_identity = cid(200);
                }),
                ds(128, 6, 128, 1),
                ABetter,
            ),
            (
                "priority2 higher loses",
                with(&|d| d.gm_priority2 = 129),
                ds(128, 6, 128, 200),
                BBetter,
            ),
            (
                "clockIdentity lower wins",
                with(&|d| d.gm_identity = cid(1)),
                ds(128, 6, 128, 2),
                ABetter,
            ),
            (
                "clockIdentity higher loses",
                with(&|d| d.gm_identity = cid(3)),
                ds(128, 6, 128, 2),
                BBetter,
            ),
            // Figure 28: same grandmaster.
            (
                "stepsRemoved A more than 1 below B",
                with(&|d| d.steps_removed = 1),
                with(&|d| d.steps_removed = 3),
                ABetter,
            ),
            (
                "stepsRemoved A more than 1 above B",
                with(&|d| d.steps_removed = 3),
                with(&|d| d.steps_removed = 1),
                BBetter,
            ),
            (
                "A one step further, receiver(A) < sender(A)",
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(20, 1);
                    d.sender = pid(30, 1);
                }),
                with(&|d| d.steps_removed = 1),
                BBetter,
            ),
            (
                "A one step further, receiver(A) > sender(A)",
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(40, 1);
                    d.sender = pid(30, 1);
                }),
                with(&|d| d.steps_removed = 1),
                BBetterByTopology,
            ),
            (
                "A one step further, receiver(A) = sender(A): ERROR-1",
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(30, 1);
                    d.sender = pid(30, 1);
                }),
                with(&|d| d.steps_removed = 1),
                Error1,
            ),
            (
                "B one step further, receiver(B) < sender(B)",
                with(&|d| d.steps_removed = 1),
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(20, 1);
                    d.sender = pid(30, 1);
                }),
                ABetter,
            ),
            (
                "B one step further, receiver(B) > sender(B)",
                with(&|d| d.steps_removed = 1),
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(40, 1);
                    d.sender = pid(30, 1);
                }),
                ABetterByTopology,
            ),
            (
                "B one step further, receiver(B) = sender(B): ERROR-1",
                with(&|d| d.steps_removed = 1),
                with(&|d| {
                    d.steps_removed = 2;
                    d.receiver = pid(30, 1);
                    d.sender = pid(30, 1);
                }),
                Error1,
            ),
            (
                "equal steps, sender(A) < sender(B)",
                with(&|d| d.sender = pid(10, 1)),
                with(&|d| d.sender = pid(10, 2)),
                ABetterByTopology,
            ),
            (
                "equal steps, sender(A) > sender(B)",
                with(&|d| d.sender = pid(11, 1)),
                with(&|d| d.sender = pid(10, 9)),
                BBetterByTopology,
            ),
            (
                "equal senders, receiver port(A) < receiver port(B)",
                with(&|d| d.receiver = pid(100, 1)),
                with(&|d| d.receiver = pid(100, 2)),
                ABetterByTopology,
            ),
            (
                "equal senders, receiver port(A) > receiver port(B)",
                with(&|d| d.receiver = pid(100, 3)),
                with(&|d| d.receiver = pid(100, 2)),
                BBetterByTopology,
            ),
            ("identical datasets: ERROR-2", base, base, Error2),
        ];
        for (row, a, b, want) in rows {
            assert_eq!(compare_datasets(&a, &b), want, "{row}");
        }
    }

    /// Foreign master qualification (1588-2008 9.3.2.5): at least
    /// FOREIGN_MASTER_THRESHOLD (2) distinct Announces within
    /// FOREIGN_MASTER_TIME_WINDOW (4) of the master's announce intervals.
    /// Distinct means a different sequenceId.
    #[test]
    fn qualification_table() {
        let me = PortIdentity::new(cid(100), 1);
        // (row, logAnnounceInterval, [(rx time ms, sequenceId)], check at ms, qualified)
        type Row<'a> = (&'a str, i8, &'a [(u64, u16)], u64, bool);
        let rows: &[Row] = &[
            ("one Announce", 0, &[(10_000, 1)], 10_000, false),
            (
                "two in the window",
                0,
                &[(10_000, 1), (11_000, 2)],
                11_000,
                true,
            ),
            (
                "two 5 s apart, 4 s window",
                0,
                &[(10_000, 1), (15_000, 2)],
                15_000,
                false,
            ),
            (
                "third one requalifies",
                0,
                &[(10_000, 1), (15_000, 2), (16_000, 3)],
                16_000,
                true,
            ),
            (
                "two with the same sequenceId",
                0,
                &[(10_000, 7), (11_000, 7)],
                11_000,
                false,
            ),
            (
                "duplicate does not make three",
                0,
                &[(10_000, 7), (10_001, 7), (10_002, 7)],
                10_002,
                false,
            ),
            (
                "older sequenceId is not counted",
                0,
                &[(10_000, 5), (10_500, 4)],
                10_500,
                false,
            ),
            (
                "rollover 65535 to 0 is newer",
                0,
                &[(10_000, 65_535), (11_000, 0)],
                11_000,
                true,
            ),
            (
                "counter restart far behind counts",
                0,
                &[(10_000, 1_000), (11_000, 0)],
                11_000,
                true,
            ),
            (
                "2 s interval: 7 s apart is in the 8 s window",
                1,
                &[(0, 1), (7_000, 2)],
                7_000,
                true,
            ),
            (
                "2 s interval: 9 s apart is not",
                1,
                &[(0, 1), (9_000, 2)],
                9_000,
                false,
            ),
            (
                "window ends: qualified, then not",
                0,
                &[(10_000, 1), (11_000, 2)],
                14_500,
                false,
            ),
        ];
        const MS: u64 = 1_000_000;
        for &(row, log, rx, at, want) in rows {
            let mut t = ForeignMasterTable::new();
            let (h, a) = announce_from(5, 128, log);
            for &(ms, seq) in rx {
                rec(&mut t, &h, &a, seq, ms * MS);
            }
            assert_eq!(t.best(at * MS, me).is_some(), want, "{row}");
        }
    }

    #[test]
    fn duplicate_and_stale_announces_change_nothing() {
        let mut t = ForeignMasterTable::new();
        let (h, a) = announce_from(5, 100, 0);
        assert_eq!(rec(&mut t, &h, &a, 10, S), RecordOutcome::Recorded);
        let mut worse = a;
        worse.gm_priority1 = 200;
        assert_eq!(rec(&mut t, &h, &worse, 10, 2 * S), RecordOutcome::Duplicate);
        assert_eq!(rec(&mut t, &h, &worse, 9, 2 * S), RecordOutcome::Stale);
        assert_eq!(
            rec(&mut t, &h, &worse, 10u16.wrapping_sub(16), 2 * S),
            RecordOutcome::Stale
        );
        let e = t.get(&h.source_port_identity).unwrap();
        assert_eq!(
            e.announce.gm_priority1, 100,
            "older data never overwrites newer"
        );
        assert_eq!(e.last_rx_host_ns, S);
        assert_eq!(e.last_sequence_id, 10);
        // Newer overwrites.
        assert_eq!(rec(&mut t, &h, &worse, 11, 3 * S), RecordOutcome::Recorded);
        let e = t.get(&h.source_port_identity).unwrap();
        assert_eq!(e.announce.gm_priority1, 200);
        // More than the reorder window behind: the master restarted.
        assert_eq!(
            rec(&mut t, &h, &a, 11u16.wrapping_sub(17), 4 * S),
            RecordOutcome::Recorded
        );
    }

    #[test]
    fn announce_receipt_timeout_and_expiry() {
        let me = PortIdentity::new(cid(100), 1);
        let mut t = ForeignMasterTable::new();
        let (h, a) = announce_from(5, 128, 1); // 2 s interval
        t.record(&h, &a, Some(Ipv4Addr::new(10, 0, 0, 5)), 0);
        rec(&mut t, &h, &a, 1, 2 * S);
        let e = t.get(&h.source_port_identity).unwrap();
        assert_eq!(e.src_ip, Some(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(!e.is_timed_out(8 * S));
        assert!(e.is_timed_out(8 * S + 1));
        assert_eq!(t.expire(8 * S), 0);
        assert_eq!(t.expire(8 * S + 1), 1);
        assert!(t.best(8 * S + 1, me).is_none());
    }

    /// announceReceiptTimeout is configurable (AES67 range 2..10); it
    /// applies to entries already in the table too.
    #[test]
    fn announce_receipt_timeout_is_configurable() {
        let mut t = ForeignMasterTable::new();
        assert_eq!(t.receipt_timeout(), ANNOUNCE_RECEIPT_TIMEOUT);
        let (h, a) = announce_from(5, 128, 0); // 1 s interval
        rec(&mut t, &h, &a, 1, 0);
        t.set_receipt_timeout(2);
        let e = t.get(&h.source_port_identity).unwrap();
        assert!(!e.is_timed_out(2 * S));
        assert!(e.is_timed_out(2 * S + 1));
        t.set_receipt_timeout(10);
        let (h2, a2) = announce_from(6, 128, 0);
        rec(&mut t, &h2, &a2, 1, 0);
        let e = t.get(&h2.source_port_identity).unwrap();
        assert!(!e.is_timed_out(10 * S));
        assert!(e.is_timed_out(10 * S + 1));
    }

    #[test]
    fn best_picks_lowest_priority1() {
        let me = PortIdentity::new(cid(100), 1);
        let mut t = ForeignMasterTable::new();
        for (gm, p1) in [(1u8, 250u8), (2, 128), (3, 200)] {
            let (h, a) = announce_from(gm, p1, 0);
            rec(&mut t, &h, &a, 1, 0);
            rec(&mut t, &h, &a, 2, S);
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
