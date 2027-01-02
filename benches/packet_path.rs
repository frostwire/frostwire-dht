//! Benchmarks of the whole path of a datagram through [`Dht`]: decode, node,
//! storage and encode for a query, and a complete `get_peers` lookup for the
//! reply path. Also measures IPv4 peer replacement in storage.
//!
//! Run with `cargo bench --bench packet_path`.
//!
//! [`Dht`]: frostwire_dht::tracker::Dht

mod common;

use std::hint::black_box;
use std::net::SocketAddr;
use std::time::Duration;

use common::{Lookup, Server};
use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use frostwire_dht::bencode::Entry;
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::storage::{DefaultStorage, DhtStorage};
use frostwire_dht::time::Time;
use frostwire_dht::Sha1Hash;

fn bench_queries(c: &mut Criterion) {
    let mut s = Server::new();
    let (swarm, unknown) = (s.swarm, s.unknown);
    let cases = [
        ("ping", s.queries("ping", |_| {})),
        (
            "find_node",
            s.queries("find_node", |a| {
                a.set("target", unknown.0);
            }),
        ),
        (
            "find_node_repeated_want",
            s.queries("find_node", |a| {
                a.set("target", unknown.0)
                    .set("want", Entry::List(vec![Entry::from("n4"); 100]));
            }),
        ),
        (
            "get_peers_unknown",
            s.queries("get_peers", |a| {
                a.set("info_hash", unknown.0);
            }),
        ),
        (
            "get_peers_500",
            s.queries("get_peers", |a| {
                a.set("info_hash", swarm.0);
            }),
        ),
        (
            "scrape_500",
            s.queries("get_peers", |a| {
                a.set("info_hash", swarm.0).set("scrape", 1);
            }),
        ),
        ("announce_peer", s.announces(unknown)),
    ];
    let mut group = c.benchmark_group("query");
    for (name, queries) in &cases {
        group.bench_function(*name, |b| b.iter(|| black_box(s.answer(queries))));
    }
    group.finish();
}

fn bench_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("lookup");
    for (name, peers) in [("get_peers", 0), ("get_peers_100_values", 100)] {
        let mut l = Lookup::new(2000, peers);
        let replies = l.run();
        assert!(replies >= 8, "the lookup must converge: {replies} replies");
        group.throughput(Throughput::Elements(replies as u64));
        group.bench_function(name, |b| b.iter(|| black_box(l.run())));
    }
    group.finish();
}

fn bench_ipv4_replacement(c: &mut Criterion) {
    let mut storage = DefaultStorage::with_system(&DhtSettings::default());
    let ih = Sha1Hash::default();
    let mut now = Time::ZERO;
    // Cycle through one more port than the address can keep.
    let mut announce = |port| {
        now = now + Duration::from_millis(1);
        storage.set_time(now);
        storage.announce_peer(&ih, SocketAddr::from(([1, 1, 1, 1], port)), "", false);
    };
    for port in 1..=17 {
        announce(port);
    }
    let mut ports = (1..=17).cycle();
    c.bench_function("storage/ipv4_replacement", |b| {
        b.iter(|| announce(ports.next().expect("infinite port cycle")));
    });
}

criterion_group!(benches, bench_queries, bench_lookup, bench_ipv4_replacement);
criterion_main!(benches);
