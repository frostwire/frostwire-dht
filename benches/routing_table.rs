//! Benchmarks of the routing table's hot paths: answering `find_node`
//! (every incoming query and every traversal step), inserting nodes
//! (`node_seen` on every reply) and `classify_prefix`.
//!
//! Run with `cargo bench --bench routing_table`; add `-- --save-baseline x`
//! to keep a baseline and `-- --baseline x` to compare.

use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use frostwire_dht::net::{is_local, Protocol};
use frostwire_dht::node_id::{generate_id_impl, generate_random_id};
use frostwire_dht::rng::{Rng, TestRng};
use frostwire_dht::routing_table::{classify_prefix, FindNodeOptions, RoutingTable};
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::time::Time;
use frostwire_dht::Sha1Hash;

/// A random public IPv4 address, every bit free.
///
/// Forcing any bit that BEP 42 hashes (the mask is `03.0f.3f.ff`) makes the
/// CRC32C prefix of the generated IDs linearly dependent: the table then never
/// grows past the first bucket whose prefix cannot occur, and the benchmark
/// measures a table much shallower than a real one.
fn random_public_ip(rng: &mut TestRng) -> IpAddr {
    loop {
        let ip = Ipv4Addr::from(rng.next_u32());
        let ip_addr = IpAddr::V4(ip);
        if !is_local(ip_addr) && !ip.is_unspecified() {
            return ip_addr;
        }
    }
}

/// `n` distinct (ID, endpoint) pairs with BEP 42 valid IDs.
fn contacts(rng: &mut TestRng, n: usize) -> Vec<(Sha1Hash, SocketAddr)> {
    (0..n)
        .map(|i| {
            let ip = random_public_ip(rng);
            let id = generate_id_impl(ip, rng.next_u32(), rng);
            (id, SocketAddr::new(ip, 1024 + (i % 60_000) as u16))
        })
        .collect()
}

fn now() -> Time {
    Time::ZERO + Duration::from_secs(1000)
}

fn filled_table(rng: &mut TestRng, nodes: usize) -> RoutingTable {
    let mut table = RoutingTable::new(
        generate_random_id(rng),
        Protocol::V4,
        8,
        &DhtSettings::default(),
    );
    for (id, ep) in contacts(rng, nodes) {
        table.node_seen(id, ep, 40, now());
    }
    table
}

fn bench_find_node(c: &mut Criterion) {
    let mut rng = TestRng::new(1);
    let table = filled_table(&mut rng, 20_000);
    let targets: Vec<Sha1Hash> = (0..1024).map(|_| generate_random_id(&mut rng)).collect();
    let mut i = 0;
    c.bench_function("find_node/8_of_full_table", |b| {
        b.iter(|| {
            i = (i + 1) % targets.len();
            black_box(table.find_node(black_box(&targets[i]), FindNodeOptions::NONE, 8))
        });
    });
    let requester = random_public_ip(&mut rng);
    c.bench_function("find_node/8_for_requester", |b| {
        b.iter(|| {
            i = (i + 1) % targets.len();
            black_box(table.find_node_for(black_box(&targets[i]), requester))
        });
    });
}

fn bench_node_seen(c: &mut Criterion) {
    let mut rng = TestRng::new(2);
    let seed_table = filled_table(&mut rng, 5_000);
    let fresh = contacts(&mut rng, 4096);
    // Mostly rejected or cached nodes: the steady state of a full table.
    c.bench_function("node_seen/into_populated_table", |b| {
        b.iter_batched(
            || seed_table.clone(),
            |mut t| {
                for (id, ep) in &fresh[..64] {
                    black_box(t.node_seen(*id, *ep, 35, now()));
                }
                t
            },
            BatchSize::LargeInput,
        );
    });
    let known: Vec<_> = seed_table
        .live_nodes()
        .map(|e| (e.id, e.endpoint))
        .collect();
    let mut t = seed_table;
    let mut i = 0;
    c.bench_function("node_seen/refresh_known_node", |b| {
        b.iter(|| {
            i = (i + 1) % known.len();
            let (id, ep) = known[i];
            black_box(t.node_seen(id, ep, 35, now()))
        });
    });
}

fn bench_classify_prefix(c: &mut Criterion) {
    let mut rng = TestRng::new(3);
    let ids: Vec<Sha1Hash> = (0..256).map(|_| generate_random_id(&mut rng)).collect();
    c.bench_function("classify_prefix", |b| {
        b.iter(|| {
            ids.iter()
                .map(|id| u32::from(classify_prefix(black_box(5), false, 8, id)))
                .sum::<u32>()
        });
    });
}

/// The table a node ends up with in a DHT of a million nodes: 18 buckets,
/// about 350 live nodes.
fn bench_large_dht(c: &mut Criterion) {
    let mut rng = TestRng::new(4);
    let mut table = filled_table(&mut rng, 1_000_000);
    assert!(
        table.num_active_buckets() >= 17,
        "the table is too shallow: the generated IPs or IDs are not uniform"
    );
    let targets: Vec<Sha1Hash> = (0..1024).map(|_| generate_random_id(&mut rng)).collect();
    // Targets sharing 8 to 23 bits with our ID, as in a lookup near us.
    let near: Vec<Sha1Hash> = targets
        .iter()
        .enumerate()
        .map(|(i, target)| {
            let mut id = table.id();
            let shared = 1 + i % 2;
            id.0[shared + 1..].copy_from_slice(&target.0[shared + 1..]);
            id.0[shared] ^= target.0[shared] | 1;
            id
        })
        .collect();
    for (name, targets) in [("random", &targets), ("near_us", &near)] {
        let mut i = 0;
        c.bench_function(&format!("large_dht/find_node_{name}"), |b| {
            b.iter(|| {
                i = (i + 1) % targets.len();
                black_box(table.find_node(black_box(&targets[i]), FindNodeOptions::NONE, 8))
            });
        });
    }
    let known: Vec<_> = table.live_nodes().map(|e| (e.id, e.endpoint)).collect();
    let mut i = 0;
    c.bench_function("large_dht/node_seen_known", |b| {
        b.iter(|| {
            i = (i + 1) % known.len();
            let (id, ep) = known[i];
            black_box(table.node_seen(id, ep, 35, now()))
        });
    });
    // Mostly rejected or cached: the steady state of a full table.
    let fresh = contacts(&mut rng, 65_536);
    let mut i = 0;
    c.bench_function("large_dht/node_seen_fresh", |b| {
        b.iter(|| {
            i = (i + 1) % fresh.len();
            let (id, ep) = fresh[i];
            black_box(table.node_seen(id, ep, 35, now()))
        });
    });
}

criterion_group!(
    benches,
    bench_large_dht,
    bench_find_node,
    bench_node_seen,
    bench_classify_prefix
);
criterion_main!(benches);
