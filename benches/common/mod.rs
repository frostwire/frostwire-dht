//! Scenarios shared by the packet-path benches: a tracker with a populated
//! routing table and storage, driven only through [`Dht::incoming_packet`]
//! and [`Dht::poll_transmit`] with raw datagrams, as the UDP driver does.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use frostwire_dht::bencode::{decode, Entry};
use frostwire_dht::net::{write_endpoint, write_nodes};
use frostwire_dht::node_id::{compare_ref, generate_id_impl};
use frostwire_dht::rng::{Rng, TestRng};
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::storage::{DefaultStorage, DhtStorage};
use frostwire_dht::time::Time;
use frostwire_dht::tracker::{Dht, SocketId};
use frostwire_dht::Sha1Hash;

/// Distinct senders a scenario cycles through: enough that the DoS blocker
/// never bans one.
const SENDERS: usize = 4096;

/// Peers stored for the swarm of [`Server::swarm`] (the `max_peers` default).
pub const SWARM: usize = 500;

/// A public IPv4 contact with a BEP 42 valid ID, outside the ranges the
/// tracker ignores.
fn contact(rng: &mut TestRng) -> (Sha1Hash, SocketAddr) {
    let host = rng.next_u32() & 0x00ff_ffff;
    let first = 64 + rng.random(60); // 64..=124: no dark or multicast /8
    let ip = IpAddr::V4(Ipv4Addr::from(first << 24 | host));
    let id = generate_id_impl(ip, rng.next_u32(), rng);
    (id, SocketAddr::new(ip, 1024 + rng.random(60_000) as u16))
}

fn start_time() -> Time {
    Time::ZERO + Duration::from_secs(100_000)
}

/// A running single-stack tracker answering queries.
pub struct Server {
    dht: Dht,
    socket: SocketId,
    now: Time,
    senders: Vec<(Sha1Hash, SocketAddr)>,
    next: usize,
    /// An info-hash with [`SWARM`] peers, one in five a seed.
    pub swarm: Sha1Hash,
    /// Info-hashes nobody announced.
    pub unknown: Sha1Hash,
}

impl Server {
    /// A tracker with a full routing table and 1000 torrents. The node's
    /// random source is seeded, so every run has the same table; the
    /// storage keeps the operating system's clock and random source.
    pub fn new() -> Self {
        let mut rng = TestRng::new(1);
        let settings = DhtSettings {
            upload_rate_limit: i32::MAX,
            ..DhtSettings::default()
        };
        let mut storage = DefaultStorage::with_system(&settings);
        let swarm = rng.random_hash();
        for i in 0..SWARM {
            let (_, ep) = contact(&mut rng);
            storage.announce_peer(&swarm, ep, "a torrent name of usual length", i % 5 == 0);
        }
        for _ in 0..1000 {
            let ih = rng.random_hash();
            for _ in 0..3 {
                storage.announce_peer(&ih, contact(&mut rng).1, "", false);
            }
        }
        let now = start_time();
        let mut dht = Dht::builder(settings)
            .storage(Box::new(storage))
            .rng(Box::new(TestRng::new(3)))
            .build();
        let local = "10.0.0.2:6881".parse().expect("a valid endpoint");
        let socket = dht.add_socket(local, None, now);
        let table = dht.node_mut(socket).expect("just added").table_mut();
        for _ in 0..20_000 {
            let (id, ep) = contact(&mut rng);
            table.node_seen(id, ep, 40, now);
        }
        let senders = (0..SENDERS).map(|_| contact(&mut rng)).collect();
        Self {
            dht,
            socket,
            now,
            senders,
            next: 0,
            swarm,
            unknown: rng.random_hash(),
        }
    }

    /// One query datagram per sender: `q` with the arguments `args` adds.
    pub fn queries(&self, q: &str, args: impl Fn(&mut Entry)) -> Vec<Vec<u8>> {
        self.senders
            .iter()
            .map(|(id, _)| {
                let mut a = Entry::dict();
                a.set("id", id.0);
                args(&mut a);
                let mut e = Entry::dict();
                e.set("a", a)
                    .set("q", q)
                    .set("t", "aa")
                    .set("v", "LT\x01\x02")
                    .set("y", "q");
                e.encode()
            })
            .collect()
    }

    /// `announce_peer` datagrams for `info_hash` with valid write tokens.
    pub fn announces(&mut self, info_hash: Sha1Hash) -> Vec<Vec<u8>> {
        let gets = self.queries("get_peers", |a| {
            a.set("info_hash", info_hash.0);
        });
        let tokens: HashMap<Sha1Hash, Vec<u8>> = (0..SENDERS)
            .map(|_| {
                let id = self.senders[self.next].0;
                let reply = self.answer(&gets);
                let node = decode(&reply).expect("a valid reply");
                let r = node.dict_find_dict(b"r").expect("a response");
                (id, r.dict_find_string_value(b"token", b"").to_vec())
            })
            .collect();
        self.senders
            .iter()
            .map(|(id, _)| {
                let mut a = Entry::dict();
                a.set("id", id.0)
                    .set("info_hash", info_hash.0)
                    .set("name", "a torrent name of usual length")
                    .set("port", 6881)
                    .set("token", tokens[id].clone());
                let mut e = Entry::dict();
                e.set("a", a)
                    .set("q", "announce_peer")
                    .set("t", "aa")
                    .set("y", "q");
                e.encode()
            })
            .collect()
    }

    /// Feeds the next sender's datagram and returns the reply's bytes.
    pub fn answer(&mut self, queries: &[Vec<u8>]) -> Vec<u8> {
        let i = self.next;
        self.next = (i + 1) % SENDERS;
        self.now = self.now + Duration::from_micros(10);
        self.dht
            .incoming_packet(self.socket, self.senders[i].1, &queries[i], self.now);
        while self.dht.poll_event().is_some() {}
        self.dht
            .poll_transmit()
            .expect("every query is answered")
            .payload
    }
}

/// A tracker looking info-hashes up in a scripted network.
pub struct Lookup {
    dht: Dht,
    socket: SocketId,
    now: Time,
    target: Sha1Hash,
    /// Each node's reply, split around its two-byte transaction id.
    replies: HashMap<SocketAddr, (Vec<u8>, &'static [u8])>,
}

impl Lookup {
    /// A network of `nodes` nodes, each answering with a token, eight nodes
    /// closer to the target than itself and, for the closest ones, `peers`
    /// peers.
    pub fn new(nodes: usize, peers: usize) -> Self {
        let mut rng = TestRng::new(2);
        let target = rng.random_hash();
        let mut all: Vec<_> = (0..nodes).map(|_| contact(&mut rng)).collect();
        all.sort_by(|a, b| {
            if compare_ref(&a.0, &b.0, &target) {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        });
        let mut replies = HashMap::new();
        for (rank, (id, ep)) in all.iter().enumerate() {
            let window = (rank / 4).max(24).min(nodes) as u32;
            let listed: Vec<_> = (0..8)
                .map(|_| &all[rng.random(window - 1) as usize])
                .collect();
            let mut r = Entry::dict();
            r.set("id", id.0)
                .set("nodes", write_nodes(listed.iter().map(|n| (&n.0, &n.1))))
                .set("token", "tokn");
            if rank < 16 && peers > 0 {
                let values = (0..peers).map(|_| {
                    let mut out = Vec::new();
                    write_endpoint(&contact(&mut rng).1, &mut out);
                    Entry::Str(out)
                });
                r.set("values", Entry::List(values.collect()));
            }
            let mut head = b"d2:ip6:abcdef1:r".to_vec();
            r.encode_into(&mut head);
            head.extend_from_slice(b"1:t2:");
            replies.insert(*ep, (head, &b"1:v4:LT\x01\x021:y1:re"[..]));
        }
        let settings = DhtSettings {
            upload_rate_limit: i32::MAX,
            ..DhtSettings::default()
        };
        let now = start_time();
        let mut dht = Dht::builder(settings)
            .rng(Box::new(TestRng::new(3)))
            .build();
        let local = "10.0.0.2:6881".parse().expect("a valid endpoint");
        let socket = dht.add_socket(local, None, now);
        let table = dht.node_mut(socket).expect("just added").table_mut();
        for (id, ep) in &all {
            table.node_seen(*id, *ep, 40, now);
        }
        Self {
            dht,
            socket,
            now,
            target,
            replies,
        }
    }

    /// Runs one `get_peers` lookup to the end; returns the replies handled.
    pub fn run(&mut self) -> usize {
        self.now = self.now + Duration::from_secs(20);
        self.dht.get_peers(self.target, self.now);
        let mut handled = 0;
        let mut packet = Vec::new();
        while let Some(d) = self.dht.poll_transmit() {
            let tid = d
                .payload
                .windows(5)
                .rposition(|w| w == b"1:t2:")
                .expect("a query has a transaction id")
                + 5;
            let (head, tail) = &self.replies[&d.to];
            packet.clear();
            packet.extend_from_slice(head);
            packet.extend_from_slice(&d.payload[tid..tid + 2]);
            packet.extend_from_slice(tail);
            self.dht
                .incoming_packet(self.socket, d.to, &packet, self.now);
            handled += 1;
        }
        while self.dht.poll_event().is_some() {}
        handled
    }
}
