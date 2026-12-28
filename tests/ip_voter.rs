//! The vote on our external address: the voter's rules, and which datagrams
//! count as votes for a [`Dht`]. Not a port of `test/test_ip_voter.cpp`: the
//! rules differ on purpose, see `docs/PORTING.md`.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use frostwire_dht::bencode::{decode, Entry};
use frostwire_dht::events::Event;
use frostwire_dht::ip_voter::{ExternalAddressVoters, IpVoter};
use frostwire_dht::node_id::verify_id;
use frostwire_dht::rng::TestRng;
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::testing::ep;
use frostwire_dht::time::Time;
use frostwire_dht::tracker::{Dht, SocketId};

const MINUTE: Duration = Duration::from_secs(60);

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// A reporter in network number `n`.
fn net(n: u8) -> IpAddr {
    IpAddr::from([50, n, 1, 1])
}

fn now() -> Time {
    Time::ZERO + Duration::from_secs(1_000)
}

/// A voter that adopted `addr` at `at`.
fn settled(addr: IpAddr, at: Time) -> IpVoter {
    let mut v = IpVoter::new();
    let adopted: Vec<_> = (0..3)
        .filter_map(|n| v.cast_vote(addr, net(n), at))
        .collect();
    assert_eq!(adopted, [addr]);
    v
}

/// The first address needs three networks; more reports from one network,
/// for the same or other addresses, add nothing.
#[test]
fn test_first_address_needs_three_networks() {
    let (us, lie) = (ip("8.8.4.4"), ip("9.9.9.9"));
    let mut v = IpVoter::new();
    for host in 1..=200 {
        assert_eq!(
            v.cast_vote(lie, IpAddr::from([50, 0, 1, host]), now()),
            None
        );
        let other = IpAddr::from([9, 9, 8, host]);
        assert_eq!(
            v.cast_vote(other, IpAddr::from([50, 0, 1, host]), now()),
            None
        );
    }
    assert_eq!(v.cast_vote(us, net(1), now()), None);
    assert_eq!(v.cast_vote(us, net(2), now()), None);
    assert_eq!(v.external_address(), None);
    assert_eq!(v.cast_vote(us, net(3), now()), Some(us)); // 3 of 4 votes
    assert_eq!(v.external_address(), Some(us));

    // an IPv6 network is a /64
    let us = ip("2600::1");
    let mut v = IpVoter::new();
    for source in ["2001:db8::1", "2001:db8::2", "2001:db8:0:1::1"] {
        assert_eq!(v.cast_vote(us, ip(source), now()), None);
    }
    assert_eq!(v.cast_vote(us, ip("2001:db8:0:2::1"), now()), Some(us));
}

/// Two thirds of the votes must agree, however many there are.
#[test]
fn test_a_contested_address_needs_two_thirds() {
    let (us, lie) = (ip("8.8.4.4"), ip("9.9.9.9"));
    let mut v = IpVoter::new();
    assert_eq!(v.cast_vote(lie, net(100), now()), None);
    assert_eq!(v.cast_vote(lie, net(101), now()), None);
    for n in 0..3 {
        assert_eq!(v.cast_vote(us, net(n), now()), None, "{n}");
    }
    assert_eq!(v.cast_vote(us, net(3), now()), Some(us)); // 4 of 6
}

/// A node behind a NAT that shows every destination another address settles
/// on none.
#[test]
fn test_no_agreement_adopts_nothing() {
    let mut v = IpVoter::new();
    for n in 0..200 {
        let shown = IpAddr::from([8, 8, 4, n % 4 + 1]);
        assert_eq!(v.cast_vote(shown, net(n), now()), None);
    }
}

/// Addresses nobody on the internet can see us at are not counted, nor is one
/// of another family than its reporter's.
#[test]
fn test_impossible_addresses_are_ignored() {
    let v4 = [
        "0.0.0.0",
        "127.0.0.1",
        "10.1.2.3",
        "192.168.1.2",
        "172.16.0.1",
        "169.254.1.1",
        "100.64.0.1",
        "224.0.0.1",
        "255.255.255.255",
    ];
    let v6 = [
        "::",
        "::1",
        "fe80::1",
        "fc00::1",
        "ff02::1",
        "::ffff:8.8.4.4",
    ];
    let mut v = IpVoter::new();
    for n in 0..10 {
        let source6 = IpAddr::from([0x2600, u16::from(n), 0, 0, 0, 0, 0, 1]);
        for a in v4 {
            assert_eq!(v.cast_vote(ip(a), net(n), now()), None, "{a}");
        }
        for a in v6 {
            assert_eq!(v.cast_vote(ip(a), source6, now()), None, "{a}");
        }
        assert_eq!(v.cast_vote(ip("8.8.4.4"), source6, now()), None);
        assert_eq!(v.cast_vote(ip("2600::1"), net(n), now()), None);
    }
    // and none of them used up its reporter's vote
    let us = ip("8.8.4.4");
    assert_eq!(v.cast_vote(us, net(0), now()), None);
    assert_eq!(v.cast_vote(us, net(1), now()), None);
    assert_eq!(v.cast_vote(us, net(2), now()), Some(us));
}

/// Votes are forgotten after ten minutes, or once there are 64.
#[test]
fn test_rounds_end() {
    let us = ip("8.8.4.4");
    let mut v = IpVoter::new();
    v.cast_vote(us, net(0), now());
    v.cast_vote(us, net(1), now() + 9 * MINUTE);
    assert_eq!(v.cast_vote(us, net(2), now() + 10 * MINUTE), None);
    assert_eq!(v.cast_vote(us, net(0), now() + 11 * MINUTE), None);
    assert_eq!(v.cast_vote(us, net(1), now() + 19 * MINUTE), Some(us));

    // 64 votes for as many addresses, then three that agree
    let mut v = IpVoter::new();
    for n in 0..64 {
        let lie = IpAddr::from([9, 9, 9, n + 1]);
        assert_eq!(v.cast_vote(lie, net(n), now()), None);
    }
    assert_eq!(v.cast_vote(us, net(0), now()), None);
    assert_eq!(v.cast_vote(us, net(1), now()), None);
    assert_eq!(v.cast_vote(us, net(2), now()), Some(us));
}

/// Replacing an address takes five networks and ten minutes since the last
/// change; votes for the current one count against it.
#[test]
fn test_replacing_an_address_takes_more() {
    let (old, new) = (ip("8.8.4.4"), ip("8.8.8.8"));
    let mut v = settled(old, now());
    for n in 0..60 {
        assert_eq!(
            v.cast_vote(new, net(n), now() + 5 * MINUTE),
            None,
            "too soon"
        );
    }
    let later = now() + 20 * MINUTE;
    let mut contested = v.clone();
    for n in 0..4 {
        assert_eq!(v.cast_vote(new, net(n), later), None, "{n}");
    }
    assert_eq!(v.cast_vote(new, net(4), later), Some(new));
    assert_eq!(v.external_address(), Some(new));

    for n in 0..3 {
        assert_eq!(contested.cast_vote(old, net(100 + n), later), None);
    }
    for n in 0..5 {
        assert_eq!(contested.cast_vote(new, net(n), later), None);
    }
    assert_eq!(contested.cast_vote(new, net(5), later), Some(new)); // 6 of 9
}

/// The address in force is not announced again.
#[test]
fn test_votes_for_the_current_address_change_nothing() {
    let us = ip("8.8.4.4");
    let mut v = settled(us, now());
    for round in 1..5 {
        for n in 0..70 {
            let at = now() + round * 20 * MINUTE;
            assert_eq!(v.cast_vote(us, net(n), at), None);
        }
    }
}

/// A `Dht` on two IPv4 sockets, and the voters that watch it.
struct Voting {
    dht: Dht,
    voters: ExternalAddressVoters,
    a: SocketId,
    b: SocketId,
}

fn voting() -> Voting {
    let mut dht = Dht::builder(DhtSettings::default())
        .rng(Box::new(TestRng::new(7)))
        .build();
    let a = dht.add_socket(ep("0.0.0.0", 6881), None, now());
    let b = dht.add_socket(ep("0.0.0.0", 6882), None, now());
    let voters = ExternalAddressVoters::default();
    Voting { dht, voters, a, b }
}

/// `us` in the form of the `ip` key.
fn compact(us: IpAddr) -> Vec<u8> {
    let IpAddr::V4(us) = us else { unreachable!() };
    [&us.octets()[..], &[0x1a, 0xe1]].concat()
}

impl Voting {
    /// Pings `from` and returns the request socket `a` sent.
    fn ping(&mut self, from: SocketAddr) -> Vec<u8> {
        self.dht.add_node(from, now());
        let sent = std::iter::from_fn(|| self.dht.poll_transmit());
        let of_a: Vec<_> = sent.filter(|d| d.socket == self.a).collect();
        assert_eq!(of_a.len(), 1);
        of_a[0].payload.clone()
    }

    /// Delivers `msg` from `from` to `socket`; returns how many votes it was.
    fn deliver(&mut self, socket: SocketId, from: SocketAddr, msg: &Entry) -> usize {
        self.dht.incoming_packet(socket, from, &msg.encode(), now());
        let mut votes = 0;
        for ev in self.dht.drain_events() {
            if let Event::ExternalAddressVote { socket: s, .. } = &ev {
                assert_eq!(*s, socket);
            }
            votes += usize::from(self.voters.handle(&mut self.dht, &ev, now()));
        }
        votes
    }

    fn id_fits(&mut self, socket: SocketId, us: IpAddr) -> bool {
        verify_id(&self.dht.node_mut(socket).unwrap().nid(), us)
    }
}

/// A response to `request` that says we are at `us`.
fn response(request: &[u8], us: IpAddr) -> Entry {
    let t = decode(request).unwrap();
    let mut r = Entry::dict();
    r.set("id", [7u8; 20]);
    let mut e = Entry::dict();
    e.set("y", "r")
        .set("t", t.dict_find_string_value(b"t", b"").to_vec())
        .set("ip", compact(us))
        .set("r", r);
    e
}

/// Three nodes in different networks that answer us give the node that asked
/// a valid ID, and leave the node on the other socket alone.
#[test]
fn test_answers_make_the_node_id_valid() {
    let us = ip("8.8.4.4");
    let mut t = voting();
    let (a, b) = (t.a, t.b);
    let id_b = t.dht.node_mut(b).unwrap().nid();
    for n in 0..3 {
        assert!(!t.id_fits(a, us), "a random ID does not fit by chance");
        let from = SocketAddr::new(net(n), 6881);
        let request = t.ping(from);
        assert_eq!(t.deliver(a, from, &response(&request, us)), 1);
    }
    assert!(t.id_fits(a, us));
    assert_eq!(t.dht.node_mut(b).unwrap().nid(), id_b);
}

/// Queries, answers nobody asked for, answers on the wrong socket, errors and
/// malformed answers are no votes, whoever they come from.
#[test]
fn test_only_answers_to_our_requests_are_votes() {
    let us = ip("9.9.9.9");
    let mut t = voting();
    let (a, b) = (t.a, t.b);
    for n in 0..20 {
        let from = SocketAddr::new(net(n), 6881);
        let mut args = Entry::dict();
        args.set("id", [7u8; 20]);
        let mut query = Entry::dict();
        query
            .set("y", "q")
            .set("q", "ping")
            .set("t", "aa")
            .set("ip", compact(us))
            .set("a", args);
        assert_eq!(t.deliver(a, from, &query), 0, "query");
        while t.dht.poll_transmit().is_some() {}

        assert_eq!(
            t.deliver(a, from, &response(b"d1:t2:zze", us)),
            0,
            "unasked"
        );

        let request = t.ping(from);
        let answer = response(&request, us);
        assert_eq!(t.deliver(b, from, &answer), 0, "other socket");
        let elsewhere = SocketAddr::new(net(n + 100), 6881);
        let request = t.ping(from);
        let answer = response(&request, us);
        assert_eq!(t.deliver(a, elsewhere, &answer), 0, "other address");

        let mut error = answer.clone();
        error.set("y", "e");
        assert_eq!(t.deliver(a, from, &error), 0, "error");
        let request = t.ping(from);
        let mut malformed = response(&request, us);
        malformed.set("r", Entry::dict());
        assert_eq!(t.deliver(a, from, &malformed), 0, "no node ID");
    }
    assert!(!t.id_fits(a, us) && !t.id_fits(b, us));
}
