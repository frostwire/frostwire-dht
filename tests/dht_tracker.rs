//! Tests for `dht_tracker`: the send quota and the datagram pre-filter
//! (libtorrent RC_2_1 `src/kademlia/dht_tracker.cpp`; the quota is covered
//! upstream by `simulation/test_dht_rate_limit.cpp`).

use std::time::Duration;

use frostwire_dht::testing::addr4;
use frostwire_dht::time::Time;
use frostwire_dht::tracker::prefilter::{is_dark_internet, plausible_dht_datagram};
use frostwire_dht::tracker::quota::SendQuota;

fn t(ms: u64) -> Time {
    Time::ZERO + Duration::from_millis(ms)
}

/// A fresh quota holds one second of budget and charging past zero blocks
/// the next incoming query.
#[test]
fn test_quota_starts_with_one_second_and_blocks_when_spent() {
    let mut q = SendQuota::new(1000, t(0));
    assert_eq!(q.remaining(), 1000);
    assert!(q.has_quota(t(0), 1000));
    q.charge(1500);
    assert_eq!(q.remaining(), -500);
    assert!(!q.has_quota(t(0), 1000));
}

/// The quota accrues proportionally to the elapsed time.
#[test]
fn test_quota_accrues_with_time() {
    let mut q = SendQuota::new(1000, t(0));
    q.charge(1000);
    assert!(!q.has_quota(t(0), 1000));
    // 100 ms at 1000 B/s is 100 bytes.
    assert!(q.has_quota(t(100), 1000));
    assert_eq!(q.remaining(), 100);
}

/// The bucket never holds more than three seconds of budget.
#[test]
fn test_quota_burst_capped_at_three_seconds() {
    let mut q = SendQuota::new(1000, t(0));
    assert!(q.has_quota(t(2500), 1000));
    assert_eq!(q.remaining(), 3000);
    // a long idle gap refills, but only to the cap
    assert!(q.has_quota(t(60_000), 1000));
    assert_eq!(q.remaining(), 3000);
}

/// A limit of zero or less means "send nothing".
#[test]
fn test_quota_zero_limit_never_allows() {
    let mut q = SendQuota::new(0, t(0));
    assert!(!q.has_quota(t(10_000), 0));
    assert!(!q.has_quota(t(20_000), -5));
    assert_eq!(q.remaining(), 0);
}

/// Bursts spaced so that libtorrent's overflow guard (`max / limit`
/// microseconds) refills the whole bucket must still average the limit.
#[test]
fn test_quota_spaced_bursts_stay_within_the_limit() {
    const PACKET: usize = 100;
    for (limit, gap_ms) in [(8_000, 270), (50_000, 45), (1_000_000, 5)] {
        let mut q = SendQuota::new(limit, t(0));
        let mut sent = 0i64;
        let mut at = 0;
        while at < 60_000 {
            at += gap_ms;
            while q.has_quota(t(at), limit) {
                q.charge(PACKET);
                sent += PACKET as i64;
            }
        }
        // a minute at the limit, the 3 s burst and the last packet's overdraft
        let allowed = i64::from(limit) * 64 + PACKET as i64;
        assert!(sent <= allowed, "limit {limit}: sent {sent} of {allowed}");
        assert!(sent >= i64::from(limit) * 59, "limit {limit}: sent {sent}");
    }
}

/// A huge limit, debt and gap must not overflow. Debt is forgiven only after
/// the whole burst window.
#[test]
fn test_quota_huge_limit_does_not_overflow() {
    let mut q = SendQuota::new(i32::MAX, t(0));
    assert!(q.has_quota(t(1), i32::MAX));
    assert!(q.remaining() <= i64::from(i32::MAX));
    q.charge(usize::MAX);
    assert!(q.remaining() < 0);
    assert!(!q.has_quota(t(100), i32::MAX));
    assert!(q.has_quota(t(3_100), i32::MAX));
}

/// Only plausibly shaped datagrams are handed to the parser.
#[test]
fn test_prefilter_shape() {
    assert!(plausible_dht_datagram(
        b"d1:ad2:id20:aaaaaaaaaaaaaaaaaaaae1:q4:ping1:t2:aa1:y1:qe"
    ));
    assert!(!plausible_dht_datagram(b""));
    assert!(!plausible_dht_datagram(b"d"));
    // exactly 20 bytes: rejected (libtorrent `buf_size <= 20`)
    assert!(!plausible_dht_datagram(&b"de".repeat(10)[..20]));
    let mut ok = vec![b'd'];
    ok.extend_from_slice(&[b'x'; 19]);
    ok.push(b'e');
    assert_eq!(ok.len(), 21);
    assert!(plausible_dht_datagram(&ok));
    *ok.last_mut().unwrap() = b'x';
    assert!(!plausible_dht_datagram(&ok));
}

/// The dark-internet list matches libtorrent's `class_a` array.
#[test]
fn test_prefilter_dark_internet() {
    for first in [
        3u8, 6, 7, 9, 11, 19, 21, 22, 25, 26, 28, 29, 30, 33, 34, 48, 56,
    ] {
        assert!(is_dark_internet(addr4(&format!("{first}.1.1.1"))));
    }
    for first in [1u8, 2, 4, 8, 10, 12, 100, 200] {
        assert!(!is_dark_internet(addr4(&format!("{first}.1.1.1"))));
    }
}

/// A quota built without a time starts with one second of budget and the
/// first query accrues nothing, however late it comes (regression: the
/// tracker once started its clock at the epoch and so began with the full
/// three-second burst).
#[test]
fn test_quota_unstarted_begins_with_one_second() {
    let mut q = SendQuota::unstarted(400);
    assert!(q.has_quota(t(500_000), 400));
    assert_eq!(q.remaining(), 400);
}

/// Ports `TEST_CASE(rate_limit_non_positive)` (the tracker's `has_quota` is
/// [`SendQuota::has_quota`] here).
#[test]
fn test_rate_limit_non_positive() {
    for limit in [0, -1] {
        let mut q = SendQuota::unstarted(limit);
        assert!(!q.has_quota(t(0), limit));
    }
}

/// Ports `TEST_CASE(rate_limit_int_max)`: an increment above `INT_MAX` must
/// not overflow.
#[test]
fn test_rate_limit_int_max() {
    let mut q = SendQuota::unstarted(i32::MAX);
    assert!(q.has_quota(t(0), i32::MAX));
    assert!(q.has_quota(t(10), i32::MAX));
}

/// Ports `TEST_CASE(rate_limit_large_delta)`: a long gap must not push the
/// quota past `INT_MAX`.
#[test]
fn test_rate_limit_large_delta() {
    let mut q = SendQuota::unstarted(i32::MAX);
    assert!(q.has_quota(t(0), i32::MAX));
    assert!(q.has_quota(t(2500), i32::MAX));
    assert!(q.remaining() <= i64::from(i32::MAX));
}

/// Ports `TEST_CASE(rate_limit_accrue_limit)`: repeated accrual stays
/// capped.
#[test]
fn test_rate_limit_accrue_limit() {
    let mut q = SendQuota::unstarted(i32::MAX);
    assert!(q.has_quota(t(0), i32::MAX));
    for i in 1..=10 {
        assert!(q.has_quota(t(i * 500), i32::MAX));
        assert!(q.remaining() <= i64::from(i32::MAX));
    }
}

/// Ports `TEST_CASE(dht_tracker_ip_filter)`: a datagram from a blocked
/// address is dropped and counted, the same message from another address is
/// answered.
#[test]
fn test_dht_tracker_ip_filter() {
    use frostwire_dht::settings::DhtSettings;
    use frostwire_dht::testing::ep;
    use frostwire_dht::tracker::Dht;
    use std::sync::Arc;

    let now = t(1_000_000);
    let mut dht = Dht::builder(DhtSettings::default())
        .rng(Box::new(frostwire_dht::rng::TestRng::new(1)))
        .build();
    dht.set_ip_filter(Some(Arc::new(|ip| ip == addr4("4.4.4.4"))));
    let sock = dht.add_socket(ep("10.0.0.1", 6881), None, now);
    let msg: &[u8] = b"d1:ad2:id20:aaaaaaaaaaaaaaaaaaaae1:q4:ping1:t2:aa1:y1:qe";

    let before = dht.counters().messages_in_dropped;
    dht.incoming_packet(sock, ep("4.4.4.4", 4), msg, now);
    assert_eq!(dht.counters().messages_in_dropped, before + 1);
    assert!(dht.poll_transmit().is_none());

    dht.incoming_packet(sock, ep("4.4.4.5", 4), msg, now);
    assert!(dht.poll_transmit().is_some());
}

/// Regression test: an IP filter installed via `set_ip_filter` before
/// `add_socket` must also be propagated to the new node's `RoutingTable`, so
/// blocked peers learned indirectly (e.g. via a `nodes` list in a reply) can
/// never enter the routing table.
#[test]
fn test_add_socket_inherits_existing_ip_filter_in_routing_table() {
    use frostwire_dht::settings::DhtSettings;
    use frostwire_dht::testing::{ep, to_hash};
    use frostwire_dht::tracker::Dht;
    use std::sync::Arc;

    let now = t(1_000_000);
    let mut dht = Dht::builder(DhtSettings::default())
        .rng(Box::new(frostwire_dht::rng::TestRng::new(2)))
        .build();
    dht.set_ip_filter(Some(Arc::new(|ip| ip == addr4("4.4.4.4"))));
    let sock = dht.add_socket(ep("10.0.0.1", 6881), None, now);

    let blocked_id = to_hash("1111111111111111111111111111111111111111");
    let allowed_id = to_hash("2222222222222222222222222222222222222222");
    let table = dht.node_mut(sock).expect("node").table_mut();
    table.heard_about(blocked_id, ep("4.4.4.4", 6881), now);
    table.heard_about(allowed_id, ep("4.4.4.5", 6881), now);
    let (live, repl, _) = table.size();
    assert_eq!(live + repl, 1, "only the allowed peer may enter the table");
    assert!(table.live_nodes().all(|n| n.addr() != addr4("4.4.4.4")));
}

/// Verifies `encode_client_version` and `CLIENT_VERSION` match libtorrent
/// `93b47cd9e` (saturating the patch nibble at 15 instead of overflowing into
/// the minor version nibble).
#[test]
fn test_client_version_encoding_saturates_patch_at_15() {
    use frostwire_dht::tracker::{encode_client_version, CLIENT_VERSION};

    assert_eq!(
        encode_client_version(*b"LT", 2, 1, 3),
        [b'L', b'T', 2, 0x13]
    );
    assert_eq!(
        encode_client_version(*b"FW", 0, 1, 15),
        [b'F', b'W', 0, 0x1f]
    );
    assert_eq!(
        encode_client_version(*b"FW", 0, 1, 16),
        [b'F', b'W', 0, 0x1f],
        "patch >= 16 must saturate at 15 without bleeding into minor"
    );
    assert_eq!(
        encode_client_version(*b"FW", 0, 1, 255),
        [b'F', b'W', 0, 0x1f]
    );
    assert_eq!(
        encode_client_version(*b"FW", 0, 16, 3),
        [b'F', b'W', 0, 0xf3],
        "minor >= 16 must saturate at 15 instead of truncating"
    );
    assert_eq!(
        CLIENT_VERSION,
        encode_client_version(
            *b"FW",
            env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap(),
            env!("CARGO_PKG_VERSION_MINOR").parse().unwrap(),
            env!("CARGO_PKG_VERSION_PATCH").parse().unwrap(),
        )
    );
}

/// Every datagram carries our client version under `v` in its sorted place,
/// replacing one the embedder put in a direct request, and the rest of the
/// message is encoded unchanged.
#[test]
fn test_outgoing_datagram_carries_the_client_version_in_order() {
    use frostwire_dht::bencode::{decode, Entry};
    use frostwire_dht::rng::TestRng;
    use frostwire_dht::settings::DhtSettings;
    use frostwire_dht::tracker::{Dht, CLIENT_VERSION};

    for theirs in [None, Some("XX\x01\x02")] {
        let mut dht = Dht::builder(DhtSettings::default())
            .rng(Box::new(TestRng::new(1)))
            .build();
        dht.add_socket("10.0.0.2:6881".parse().unwrap(), None, t(0));
        let mut e = Entry::dict();
        e.set("q", "x").set("zz", 7).set("a", Entry::dict());
        if let Some(v) = theirs {
            e.set("v", v);
        }
        dht.direct_request("10.0.0.9:5555".parse().unwrap(), e, t(0));
        let sent = dht.poll_transmit().expect("the request goes out").payload;

        let node = decode(&sent).unwrap();
        assert_eq!(node.has_soft_error(), None, "sorted, no duplicate keys");
        let keys: Vec<_> = node.dict_iter().map(|(k, _)| k.string_value()).collect();
        assert_eq!(keys, [&b"a"[..], b"q", b"t", b"v", b"y", b"zz"]);
        assert_eq!(node.dict_find_string_value(b"v", b""), CLIENT_VERSION);
        assert_eq!(node.dict_find_int_value(b"zz", 0), 7);
        assert_eq!(Entry::from_node(&node).encode(), sent);
    }
}

/// Even checks spaced less than a byte apart earn the exact elapsed budget.
#[test]
fn test_quota_frequent_checks_match_one_refill() {
    for limit in [8000, i32::MAX] {
        let mut frequent = SendQuota::new(limit, t(0));
        frequent.charge(limit as usize);
        let mut once = frequent.clone();
        for i in 1..=10_000 {
            frequent.has_quota(Time::ZERO + Duration::from_nanos(i * 2500), limit);
        }
        once.has_quota(t(25), limit);
        assert_eq!(frequent.remaining(), once.remaining());
        assert_eq!(once.remaining(), i64::from(limit) / 40);
    }
}

/// Half a byte at each rate earns one byte, even with repeated or stale timestamps.
#[test]
fn test_quota_fraction_survives_rate_changes() {
    let mut q = SendQuota::new(500, t(0));
    q.charge(500);
    assert!(!q.has_quota(t(1), 500));
    assert!(!q.has_quota(t(1), 250));
    assert!(!q.has_quota(t(0), 250));
    assert!(!q.has_quota(t(1), 1000));
    assert!(!q.has_quota(t(2), 250));
    assert!(q.has_quota(t(3), 250));
    assert_eq!(q.remaining(), 1);
}

/// The largest product below the burst window still fits with a carry.
#[test]
fn test_quota_max_rate_just_below_burst_window() {
    let mut q = SendQuota::new(i32::MAX, t(0));
    q.charge(i32::MAX as usize);
    q.has_quota(Time::ZERO + Duration::from_nanos(1), i32::MAX);
    assert!(q.has_quota(t(3000), i32::MAX));
    assert_eq!(q.remaining(), i64::from(i32::MAX));
}

/// Disabled and full buckets cannot bank extra fractional credit.
#[test]
fn test_quota_discards_excess_fraction() {
    let mut q = SendQuota::new(500, t(0));
    q.has_quota(t(1), 500);
    q.has_quota(t(1), 0);
    assert!(!q.has_quota(t(2), 500));
    q.has_quota(t(3001), 500);
    q.has_quota(t(3002), 500);
    q.charge(1500);
    assert!(!q.has_quota(t(3003), 500));
}
