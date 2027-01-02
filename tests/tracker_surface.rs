//! The `Dht` tracker's control surface, driven one datagram at a time with no
//! network: the request hook, replaced settings, counters, socket errors,
//! direct requests, external-address changes, state and status snapshots.
//! The routing and lookup behavior behind them is covered by the node,
//! traversal and simulation suites; these tests pin what an embedder sees.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frostwire_dht::bencode::{decode, Entry};
use frostwire_dht::ed25519::{create_keypair, create_seed};
use frostwire_dht::events::{Event, OpId};
use frostwire_dht::item::{immutable_item_target_id, item_target_id, Item};
use frostwire_dht::rng::{Rng, TestRng};
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::storage::{DefaultStorage, DhtStorage};
use frostwire_dht::testing::{addr4, ep};
use frostwire_dht::time::Time;
use frostwire_dht::tracker::{Datagram, Dht, SocketErrorKind, SocketId};
use frostwire_dht::types::{PublicKey, SecretKey, SequenceNumber};
use frostwire_dht::Sha1Hash;

const PING: &[u8] = b"d1:ad2:id20:aaaaaaaaaaaaaaaaaaaae1:q4:ping1:t2:aa1:y1:qe";

fn now() -> Time {
    Time::ZERO + Duration::from_secs(1_000)
}

fn empty_dht() -> Dht {
    Dht::builder(DhtSettings::default())
        .rng(Box::new(TestRng::new(7)))
        .build()
}

/// A tracker with one IPv4 socket at 10.0.0.1:6881.
fn dht() -> (Dht, SocketId) {
    let mut dht = empty_dht();
    let socket = dht.add_socket(ep("10.0.0.1", 6881), None, now());
    (dht, socket)
}

fn assert_router_bootstrap(dht: &mut Dht, socket: SocketId, router: SocketAddr) {
    let d = dht
        .poll_transmit()
        .expect("expected a bootstrap request to the router");
    assert_eq!(d.socket, socket);
    assert_eq!(d.to, router);
    let msg = decode(&d.payload).expect("bootstrap query");
    let args = msg.dict_find_dict(b"a").expect("query arguments");
    assert_eq!(args.dict_find_int_value(b"bs", -1), 1);
}

fn running_with_router(router: SocketAddr) -> (Dht, SocketId) {
    let (mut dht, socket) = dht();
    dht.add_router_node(router);
    dht.start(now());
    queued(&mut dht);
    (dht, socket)
}

/// Removing the last socket preserves the router for its replacement.
#[test]
fn test_router_survives_last_socket_removal() {
    let router = ep("10.9.9.9", 6881);
    let (mut dht, old) = running_with_router(router);
    dht.remove_socket(old);
    let new = dht.add_socket(ep("10.0.0.2", 6881), None, now());
    assert_router_bootstrap(&mut dht, new, router);
}

/// A router configured before the first socket is queried at startup.
#[test]
fn test_router_before_first_socket() {
    let mut dht = empty_dht();
    let router = ep("10.9.9.9", 6881);
    dht.add_router_node(router);
    let socket = dht.add_socket(ep("10.0.0.1", 6881), None, now());
    dht.start(now());
    assert_router_bootstrap(&mut dht, socket, router);
}

/// A second socket bootstraps through the router while the first stays active.
#[test]
fn test_router_on_second_socket() {
    let router = ep("10.9.9.9", 6881);
    let (mut dht, _) = running_with_router(router);
    let second = dht.add_socket(ep("10.0.0.2", 6881), None, now());
    assert_router_bootstrap(&mut dht, second, router);
}

/// Polling only at advertised deadlines opens a slot for the second router on time.
#[test]
fn test_silent_router_opens_a_slot_on_time() {
    let (mut dht, _) = dht();
    dht.set_settings(DhtSettings {
        search_branching: 1,
        ..DhtSettings::default()
    });
    dht.start(now());
    dht.poll(now());
    dht.add_router_node(ep("10.1.1.1", 6881));
    dht.add_router_node(ep("10.2.2.2", 6881));

    let sent = now() + Duration::from_millis(50);
    dht.get_peers(Sha1Hash::of(b"torrent"), sent);
    let first = queries(&mut dht, "get_peers");
    assert_eq!(first.len(), 1);
    loop {
        let deadline = dht.next_timeout().expect("started tracker has a timer");
        dht.poll(deadline);
        let elapsed = deadline - sent;
        let next = queries(&mut dht, "get_peers");
        assert!(
            elapsed <= Duration::from_millis(1200),
            "second router delayed by {elapsed:?}"
        );
        if !next.is_empty() {
            assert!(elapsed >= Duration::from_secs(1));
            assert_ne!(next[0].1, first[0].1);
            break;
        }
    }
}

/// The bytes of everything queued for sending.
fn transmitted(dht: &mut Dht) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| dht.poll_transmit())
        .map(|d| d.payload)
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// A request hook sees the query name, may answer it itself (its response is
/// sent as is and the built-in handler is skipped), and removing it restores
/// the built-in answer.
#[test]
fn test_request_hook_answers_a_query_and_can_be_removed() {
    let (mut dht, socket) = dht();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    dht.set_request_hook(Some(Box::new(move |name, _msg, reply| {
        log.lock().expect("log").push(name.to_string());
        reply.set("hooked", "yes");
        true
    })));
    dht.incoming_packet(socket, ep("4.4.4.4", 4000), PING, now());
    let sent = transmitted(&mut dht);
    assert_eq!(sent.len(), 1);
    assert!(contains(&sent[0], b"hooked"), "the hook's answer was sent");
    assert_eq!(*seen.lock().expect("log"), ["ping"]);

    dht.set_request_hook(None);
    dht.incoming_packet(socket, ep("4.4.4.5", 4000), PING, now());
    let sent = transmitted(&mut dht);
    assert_eq!(sent.len(), 1);
    assert!(!contains(&sent[0], b"hooked"));
    assert_eq!(seen.lock().expect("log").len(), 1, "the hook is gone");
}

/// A hook that declines (returns false) leaves the built-in handler to answer.
#[test]
fn test_request_hook_returning_false_falls_through() {
    let (mut dht, socket) = dht();
    dht.set_request_hook(Some(Box::new(|_, _, _| false)));
    dht.incoming_packet(socket, ep("4.4.4.4", 4000), PING, now());
    assert_eq!(transmitted(&mut dht).len(), 1);
}

/// Replaced settings are the ones in force, and they take effect: with the
/// dark-internet filter switched on, a query from a dark-internet address is dropped
/// and counted.
#[test]
fn test_set_settings_takes_effect() {
    let (mut dht, socket) = dht();
    let mut settings = dht.settings().clone();
    settings.ignore_dark_internet = true;
    settings.max_dht_items = 11;
    dht.set_settings(settings);
    assert_eq!(dht.settings().max_dht_items, 11);

    let dropped = dht.counters().messages_in_dropped;
    dht.incoming_packet(socket, ep("3.1.1.1", 4000), PING, now());
    assert_eq!(dht.counters().messages_in_dropped, dropped + 1);
    assert!(transmitted(&mut dht).is_empty());
}

/// Counters follow the traffic: a query in and its answer out are counted
/// with their bytes, and the node-level counters count the query by kind.
#[test]
fn test_counters_follow_traffic() {
    let (mut dht, socket) = dht();
    assert_eq!(dht.counters().messages_in, 0);
    dht.incoming_packet(socket, ep("4.4.4.4", 4000), PING, now());
    let sent = transmitted(&mut dht);
    let counters = dht.counters();
    assert_eq!(counters.messages_in, 1);
    assert_eq!(counters.bytes_in, PING.len() as u64);
    assert_eq!(counters.messages_out, 1);
    assert_eq!(counters.bytes_out, sent[0].len() as u64);
    let node = dht.node_counters();
    assert!(node.ping_in == 1, "the ping was counted: {node:?}");

    // Seed one live peer in a distinct /24 (so restrict_routing_ips accepts it)
    // and exercise outbound queries so every outbound counter is verified.
    let peer = ep("5.5.5.5", 4001);
    let peer_id = frostwire_dht::Sha1Hash([0x22; 20]);
    dht.node_mut(socket)
        .expect("node")
        .table_mut()
        .node_seen(peer_id, peer, 10, now());

    let ih = frostwire_dht::Sha1Hash([0x33; 20]);
    let _ = dht.announce(
        ih,
        6881,
        frostwire_dht::announce_flags::AnnounceFlags::EMPTY,
        now(),
    );
    let reqs = transmitted(&mut dht);
    assert!(!reqs.is_empty());
    // Reply to the get_peers with a write token so announce_peer is dispatched.
    let mut r = Entry::dict();
    r.set("id", peer_id.0);
    r.set("token", b"tok1".to_vec());
    let mut reply = Entry::dict();
    let tid = frostwire_dht::bencode::decode(&reqs[0])
        .unwrap()
        .dict_find_string_value(b"t", b"")
        .to_vec();
    reply.set("t", tid);
    reply.set("y", "r");
    reply.set("r", r);
    dht.incoming_packet(socket, peer, &reply.encode(), now());
    let _ = transmitted(&mut dht);

    let _ = dht.put_immutable_item(Entry::from("val"), now());
    let get_reqs = transmitted(&mut dht);
    assert!(!get_reqs.is_empty());
    let mut r = Entry::dict();
    r.set("id", peer_id.0);
    r.set("token", b"tok2".to_vec());
    let mut reply = Entry::dict();
    let tid = frostwire_dht::bencode::decode(&get_reqs[0])
        .unwrap()
        .dict_find_string_value(b"t", b"")
        .to_vec();
    reply.set("t", tid);
    reply.set("y", "r");
    reply.set("r", r);
    dht.incoming_packet(socket, peer, &reply.encode(), now());
    let _ = transmitted(&mut dht);

    let _ = dht.sample_infohashes(peer, ih, now());
    let _ = transmitted(&mut dht);

    let mut ping_req = Entry::dict();
    ping_req.set("q", "ping");
    let _ = dht.direct_request(peer, ping_req, now());
    let _ = transmitted(&mut dht);

    let node = dht.node_counters();
    assert!(node.get_peers_out >= 1, "get_peers_out: {node:?}");
    assert!(node.announce_peer_out >= 1, "announce_peer_out: {node:?}");
    assert!(node.get_out >= 1, "get_out: {node:?}");
    assert!(node.put_out >= 1, "put_out: {node:?}");
    assert!(
        node.sample_infohashes_out >= 1,
        "sample_infohashes_out: {node:?}"
    );
    assert!(node.ping_out >= 1, "ping_out: {node:?}");
}

/// Nodes and storage are reachable by socket; an unknown socket has none.
#[test]
fn test_node_and_storage_accessors() {
    let (mut dht, socket) = dht();
    assert!(dht.node(socket).is_some());
    assert!(dht.node_mut(socket).is_some());
    assert!(dht.node(SocketId(999)).is_none());
    assert!(dht.node_mut(SocketId(999)).is_none());
    let counters = dht.storage().counters();
    assert_eq!((counters.torrents, counters.peers), (0, 0));
    assert_eq!((counters.immutable_data, counters.mutable_data), (0, 0));
}

/// An embedder's ICMP: "unreachable" ends a request waiting on that endpoint
/// at once (the answer is a timeout-shaped `None`), anything else is ignored.
#[test]
fn test_socket_error_fails_the_waiting_request() {
    let (mut dht, _) = dht();
    let target = ep("5.5.5.5", 6881);
    let op = dht.direct_request(target, Entry::dict(), now());
    assert_eq!(transmitted(&mut dht).len(), 1, "the request went out");
    dht.drain_events();

    dht.socket_error(SocketErrorKind::Other, target, now());
    assert!(dht.drain_events().is_empty(), "other errors are ignored");

    dht.socket_error(SocketErrorKind::ConnectionRefused, target, now());
    let events = dht.drain_events();
    assert!(
        events.iter().any(|e| matches!(e,
            Event::Operation { op: o, result } if *o == op
                && matches!(**result, Event::DirectResponse { reply: None, .. }))),
        "{events:?}"
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::OperationDone { op: o } if *o == op)));
    assert_eq!(dht.operations_in_flight(), 0);
}

/// A direct request to a family the tracker has no node for is answered at
/// once with `None` and finishes, without sending anything.
#[test]
fn test_direct_request_without_a_node_of_that_family() {
    let (mut dht, _) = dht();
    let v6 = ep("2001:db8::1", 6881);
    let op = dht.direct_request(v6, Entry::dict(), now());
    let events = dht.drain_events();
    assert!(events.iter().any(|e| matches!(e,
        Event::Operation { op: o, result } if *o == op
            && matches!(**result, Event::DirectResponse { reply: None, .. }))));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::OperationDone { op: o } if *o == op)));
    assert!(transmitted(&mut dht).is_empty());
}

/// `add_node` sends the endpoint a refresh query (a `get_peers` for the table's far end), and `sample_infohashes` asks it for a
/// sample; both leave from the node of the endpoint's family.
#[test]
fn test_add_node_and_sample_infohashes_send_queries() {
    let (mut dht, _) = dht();
    let peer = ep("6.6.6.6", 6881);
    dht.add_node(peer, now());
    let sent: Vec<_> = std::iter::from_fn(|| dht.poll_transmit()).collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, peer);
    assert!(contains(&sent[0].payload, b"9:get_peers"));

    let op = dht.sample_infohashes(peer, frostwire_dht::Sha1Hash::of(b"t"), now());
    let sent: Vec<_> = std::iter::from_fn(|| dht.poll_transmit()).collect();
    assert_eq!(sent.len(), 1);
    assert!(contains(&sent[0].payload, b"sample_infohashes"));
    // Each error fails the first request outstanding to the endpoint: the
    // refresh from `add_node`, then the sample.
    for _ in 0..2 {
        dht.socket_error(SocketErrorKind::ConnectionRefused, peer, now());
    }
    let events = dht.drain_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::OperationDone { op: o } if *o == op)));
}

/// A newly learned external address re-derives the node ID (BEP 42), and the
/// persisted state names the node by its local address. An unknown socket is
/// ignored.
#[test]
fn test_external_address_changes_the_node_id_and_state_reports_it() {
    let (mut dht, socket) = dht();
    let before = dht.node(socket).expect("node").nid();
    assert_eq!(dht.state().nids, [(addr4("10.0.0.1"), before)]);

    dht.set_external_address(SocketId(999), addr4("203.0.113.9"), now());
    assert_eq!(dht.node(socket).expect("node").nid(), before);

    dht.set_external_address(socket, addr4("203.0.113.9"), now());
    let after = dht.node(socket).expect("node").nid();
    assert_ne!(before, after, "the ID follows the external address");
    assert_eq!(dht.state().nids, [(addr4("10.0.0.1"), after)]);
    assert!(dht.live_nodes(&after).is_empty());
    assert!(dht.live_nodes(&before).is_empty());
}

/// `status` has one entry per node, naming its ID and covering its buckets.
#[test]
fn test_status_has_one_entry_per_node() {
    let (mut dht, socket) = dht();
    let id = dht.node(socket).expect("node").nid();
    let status = dht.status(now());
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].0, socket);
    assert_eq!(status[0].1.our_id, id);
    assert!(status[0].1.requests.is_empty());
}

/// A tracker with an IPv4 and an IPv6 socket and one IPv4 router node, which
/// answers only when a test makes it.
fn dual_stack_with_router() -> (Dht, SocketId, SocketId) {
    let (mut dht, v4) = dht();
    let v6 = dht.add_socket("[2001:db8::2]:6881".parse().expect("v6"), None, now());
    dht.add_router_node(ep("10.9.9.9", 6881));
    dht.start(now());
    (dht, v4, v6)
}

fn keys() -> (PublicKey, SecretKey) {
    create_keypair(&create_seed(&mut TestRng::new(2)))
}

/// A put callback storing `text` signed with `salt`.
fn writer(
    text: &'static str,
    salt: &'static [u8],
    seq: i64,
) -> Arc<dyn Fn(&mut Item) + Send + Sync> {
    let (pk, sk) = keys();
    Arc::new(move |item: &mut Item| {
        *item = Item::signed(Entry::from(text), salt, SequenceNumber(seq), &pk, &sk)
            .expect("small item");
    })
}

/// Advances the clock in 250 ms steps until `until`, returning the events.
fn run(dht: &mut Dht, at: &mut Time, until: Duration) -> Vec<Event> {
    let mut events = dht.drain_events();
    while *at < now() + until {
        *at = *at + Duration::from_millis(250);
        dht.poll(*at);
        events.extend(dht.drain_events());
    }
    events
}

/// The `PutDone` results of `op`: target, value and responses.
fn put_results(events: &[Event], op: OpId) -> Vec<(Sha1Hash, Entry, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Operation { op: o, result } if *o == op => match &**result {
                Event::PutDone {
                    target,
                    item,
                    responses,
                } => Some((*target, item.value().clone(), *responses)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn done(events: &[Event], op: OpId) -> bool {
    events.contains(&Event::OperationDone { op })
}

/// The datagrams queued for sending that are `query` requests: transaction id
/// and destination.
fn queries(dht: &mut Dht, query: &str) -> Vec<(Vec<u8>, SocketAddr)> {
    std::iter::from_fn(|| dht.poll_transmit())
        .filter_map(|d| {
            let msg = decode(&d.payload).expect("our own datagram");
            (msg.dict_find_string_value(b"q", b"") == query.as_bytes())
                .then(|| (msg.dict_find_string_value(b"t", b"").to_vec(), d.to))
        })
        .collect()
}

/// Delivers a response to the request `(tid, from)` with a node id, a write
/// token and, for `sample_infohashes`, the required fields.
fn answer(dht: &mut Dht, socket: SocketId, (tid, from): &(Vec<u8>, SocketAddr), at: Time) {
    let mut r = Entry::dict();
    r.set("id", [9u8; 20])
        .set("token", "tok")
        .set("interval", 0i64)
        .set("num", 0i64)
        .set("samples", "");
    let mut msg = Entry::dict();
    msg.set("y", "r").set("t", tid.as_slice()).set("r", r);
    assert!(dht.incoming_packet(socket, *from, &msg.encode(), at));
}

fn answer_mutable(
    dht: &mut Dht,
    socket: SocketId,
    (tid, peer): &(Vec<u8>, SocketAddr),
    item: &Item,
) {
    let mut r = Entry::dict();
    r.set("id", [9u8; 20]);
    if !item.is_empty() {
        r.set("v", item.value().clone())
            .set("k", item.pk().0)
            .set("sig", item.sig().0)
            .set("seq", item.seq().0);
    }
    let mut msg = Entry::dict();
    msg.set("y", "r").set("t", tid.as_slice()).set("r", r);
    assert!(dht.incoming_packet(socket, *peer, &msg.encode(), now()));
}

fn dual_stack_get(v4_item: &Item, v6_item: &Item, v6_first: bool) -> Item {
    let (mut dht, v4) = dht();
    let v6 = dht.add_socket(ep("2001:db8::1", 6881), None, now());
    let mut peers = [
        (v4, ep("5.5.5.5", 6881), v4_item),
        (v6, ep("2001:db8:1::2", 6881), v6_item),
    ];
    for (socket, peer, _) in peers {
        dht.node_mut(socket).expect("node").table_mut().node_seen(
            Sha1Hash([9; 20]),
            peer,
            10,
            now(),
        );
    }
    let op = dht.get_mutable_item(*v4_item.pk(), v4_item.salt(), now());
    let requests = queries(&mut dht, "get");
    if v6_first {
        peers.reverse();
    }
    for (socket, peer, item) in peers {
        let request = requests.iter().find(|(_, to)| *to == peer).expect("get");
        answer_mutable(&mut dht, socket, request, item);
    }

    let mut results = dht.drain_events().into_iter().filter_map(|event| {
        if let Event::Operation { op: id, result } = event {
            if let Event::GetItemDone {
                item,
                authoritative: true,
                ..
            } = *result
            {
                assert_eq!(id, op);
                return Some(item);
            }
        }
        None
    });
    let item = results.next().expect("authoritative item");
    assert!(results.next().is_none());
    item
}

/// A miss on IPv6 cannot displace a signed IPv4 value with a negative sequence.
#[test]
fn test_dual_stack_get_keeps_the_found_item() {
    let (pk, sk) = keys();
    let miss = Item::for_key(pk, b"salt");
    let found = Item::signed(Entry::from("m"), miss.salt(), SequenceNumber(-1), &pk, &sk)
        .expect("small item");
    let newer = Item::signed(Entry::from("n"), miss.salt(), SequenceNumber(2), &pk, &sk)
        .expect("small item");
    for v6_first in [true, false] {
        assert_eq!(dual_stack_get(&found, &newer, v6_first), newer);
        assert_eq!(
            dual_stack_get(&found, &miss, v6_first),
            found,
            "v6_first={v6_first}"
        );
    }
}

/// When both sockets miss, the empty result identifies the requested item.
#[test]
fn test_dual_stack_get_keeps_the_key_and_salt() {
    let miss = Item::for_key(keys().0, b"salt");
    assert_eq!(dual_stack_get(&miss, &miss, false), miss);
}

/// A put whose data callback leaves an item of another target (nothing at
/// all, or the wrong salt) still completes, reports the slot it was started
/// for, and frees the slot for the put queued behind it.
#[test]
fn test_put_completes_when_the_callback_changes_the_target() {
    let decline: Arc<dyn Fn(&mut Item) + Send + Sync> = Arc::new(|i: &mut Item| *i = Item::new());
    for (callback, left) in [
        (decline, Entry::Undefined),
        (writer("v", b"other", 1), Entry::from("v")),
    ] {
        let (mut dht, _) = dht();
        dht.start(now());
        let pk = keys().0;
        let slot = item_target_id(b"", &pk);
        let bad = dht.put_mutable_item(pk, b"", callback, now());
        let next = dht.put_mutable_item(pk, b"", writer("next", b"", 2), now());
        let events = run(&mut dht, &mut now(), Duration::from_secs(30));
        assert_eq!(put_results(&events, bad), [(slot, left, 0)]);
        assert_eq!(put_results(&events, next), [(slot, Entry::from("next"), 0)]);
        assert!(done(&events, bad) && done(&events, next));
        assert_eq!(dht.operations_in_flight(), 0);
    }
}

/// The lookup of a put cancelled by `remove_socket` keeps running, but its
/// end does not complete a later put of the same slot, nor its queue.
#[test]
fn test_cancelled_put_lookup_does_not_complete_a_later_put() {
    let (mut dht, _, v6) = dual_stack_with_router();
    let pk = keys().0;
    let slot = item_target_id(b"", &pk);
    let first = dht.put_mutable_item(pk, b"", writer("old", b"", 1), now());
    dht.remove_socket(v6);
    let mut at = now();
    run(&mut dht, &mut at, Duration::from_secs(5));
    let second = dht.put_mutable_item(pk, b"", writer("new", b"", 2), at);
    let third = dht.put_mutable_item(pk, b"", writer("third", b"", 3), at);
    // the first lookup times out at 15 s, the second only at 20 s
    let events = run(&mut dht, &mut at, Duration::from_secs(19));
    assert_eq!(put_results(&events, second), []);
    assert!(!done(&events, second) && put_results(&events, first).is_empty());
    let events = run(&mut dht, &mut at, Duration::from_secs(60));
    assert_eq!(
        put_results(&events, second),
        [(slot, Entry::from("new"), 0)]
    );
    assert_eq!(
        put_results(&events, third),
        [(slot, Entry::from("third"), 0)]
    );
    assert_eq!(dht.operations_in_flight(), 0);
}

/// The same when the cancelled put had already sent its `put` requests: their
/// acknowledgement is not counted for the later put.
#[test]
fn test_cancelled_put_request_does_not_complete_a_later_put() {
    let (mut dht, v4, v6) = dual_stack_with_router();
    let pk = keys().0;
    let slot = item_target_id(b"", &pk);
    queries(&mut dht, "get");
    dht.put_mutable_item(pk, b"", writer("old", b"", 1), now());
    let lookup = queries(&mut dht, "get");
    answer(&mut dht, v4, &lookup[0], now());
    let old_put = queries(&mut dht, "put");
    assert_eq!(old_put.len(), 1, "the first put is in its write phase");
    dht.remove_socket(v6);
    let second = dht.put_mutable_item(pk, b"", writer("new", b"", 2), now());
    let lookup = queries(&mut dht, "get");
    answer(&mut dht, v4, &old_put[0], now());
    assert_eq!(put_results(&dht.drain_events(), second), []);
    answer(&mut dht, v4, &lookup[0], now());
    let new_put = queries(&mut dht, "put");
    answer(&mut dht, v4, &new_put[0], now());
    let events = dht.drain_events();
    assert_eq!(
        put_results(&events, second),
        [(slot, Entry::from("new"), 1)]
    );
    assert!(done(&events, second));
}

/// The lookups of cancelled gets (immutable and mutable) do not count towards
/// later gets of the same target, coalesced ones included.
#[test]
fn test_cancelled_get_does_not_complete_a_later_get() {
    for mutable in [false, true] {
        let (mut dht, _, v6) = dual_stack_with_router();
        let pk = keys().0;
        let get = |dht: &mut Dht, at| {
            if mutable {
                dht.get_mutable_item(pk, b"", at)
            } else {
                dht.get_immutable_item(Sha1Hash::of(b"item"), at)
            }
        };
        get(&mut dht, now());
        dht.remove_socket(v6);
        let mut at = now();
        run(&mut dht, &mut at, Duration::from_secs(5));
        let second = get(&mut dht, at);
        let joined = get(&mut dht, at);
        let events = run(&mut dht, &mut at, Duration::from_secs(19));
        assert!(
            !events
                .iter()
                .any(|e| e.op() == Some(second) || e.op() == Some(joined)),
            "mutable={mutable}: completed by the cancelled lookup: {events:?}"
        );
        let events = run(&mut dht, &mut at, Duration::from_secs(60));
        assert!(done(&events, second) && done(&events, joined));
    }
}

/// The reply to a cancelled sample is not delivered as the result of a later
/// sample of the same endpoint.
#[test]
fn test_cancelled_sample_reply_is_not_given_to_a_later_sample() {
    let (mut dht, v4, v6) = dual_stack_with_router();
    let remote = ep("10.7.7.7", 6881);
    queries(&mut dht, "sample_infohashes");
    dht.sample_infohashes(remote, Sha1Hash::of(b"a"), now());
    let old = queries(&mut dht, "sample_infohashes");
    dht.remove_socket(v6);
    dht.drain_events();
    let second = dht.sample_infohashes(remote, Sha1Hash::of(b"b"), now());
    let new = queries(&mut dht, "sample_infohashes");
    answer(&mut dht, v4, &old[0], now());
    let events = dht.drain_events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::SampleInfohashes { .. }) || e.op() == Some(second)),
        "{events:?}"
    );
    answer(&mut dht, v4, &new[0], now());
    let events = dht.drain_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Operation { op, .. } if *op == second)));
    assert!(done(&events, second));
}

/// An immutable get and a mutable get may name the same target. Each lookup's
/// result reaches only its own kind, whichever answers first, coalesced
/// readers included, and every operation ends exactly once. This holds too
/// when the mutable lookup finds nothing.
#[test]
fn test_gets_of_two_kinds_sharing_a_target_do_not_mix() {
    for (mutable_answers_first, found) in
        [(true, true), (false, true), (true, false), (false, false)]
    {
        let (mut dht, v4, v6) = dual_stack_with_router();
        dht.remove_socket(v6);
        let (pk, sk) = keys();
        let target = item_target_id(b"", &pk);
        queries(&mut dht, "get");
        let mutable = [
            dht.get_mutable_item(pk, b"", now()),
            dht.get_mutable_item(pk, b"", now()),
        ];
        let mutable_lookup = queries(&mut dht, "get");
        let immutable = [
            dht.get_immutable_item(target, now()),
            dht.get_immutable_item(target, now()),
        ];
        let immutable_lookup = queries(&mut dht, "get");
        assert_eq!((mutable_lookup.len(), immutable_lookup.len()), (1, 1));

        let item =
            Item::signed(Entry::from("m"), b"", SequenceNumber(1), &pk, &sk).expect("small item");
        let reply = if found { item } else { Item::for_key(pk, b"") };

        let mut events = Vec::new();
        for first in [true, false] {
            let is_mutable = first == mutable_answers_first;
            if is_mutable {
                answer_mutable(&mut dht, v4, &mutable_lookup[0], &reply);
            } else {
                answer(&mut dht, v4, &immutable_lookup[0], now());
            }
            let batch = dht.drain_events();
            let (own, other) = if is_mutable {
                (mutable, immutable)
            } else {
                (immutable, mutable)
            };
            for op in own {
                assert!(done(&batch, op), "{mutable_answers_first}: {batch:?}");
            }
            assert!(
                !batch
                    .iter()
                    .any(|e| other.iter().any(|o| e.op() == Some(*o))),
                "{mutable_answers_first}: {batch:?}"
            );
            events.extend(batch);
        }
        for op in mutable.into_iter().chain(immutable) {
            let values: Vec<Entry> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Operation { op: o, result } if *o == op => match &**result {
                        Event::GetItemDone {
                            item,
                            authoritative: true,
                            ..
                        } => Some(item.value().clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            let expected = if found && mutable.contains(&op) {
                Entry::from("m")
            } else {
                Entry::Undefined
            };
            assert_eq!(values, [expected]);
            let ends = events
                .iter()
                .filter(|e| e.ends_operation() && e.op() == Some(op))
                .count();
            assert_eq!(ends, 1);
        }
        assert_eq!(dht.operations_in_flight(), 0);
    }
}

/// A reply that pushes its own sender off the result list must not strand the
/// lookup. Node B's 70 closer nodes fill the list past its cap of 100, so B's
/// request is cancelled while its reply is being read; with nothing else in
/// flight the lookup used to stop there and never end.
#[test]
fn test_lookup_ends_when_a_reply_evicts_its_own_sender() {
    /// `n` nodes near `target`; a smaller `mark` is closer.
    fn near(target: &Sha1Hash, mark: u8, n: u8, net: u8) -> Vec<(Sha1Hash, SocketAddr)> {
        (0..n)
            .map(|i| {
                let mut id = *target;
                id.0[10] ^= mark;
                id.0[19] ^= i;
                (id, SocketAddr::from(([net, 1, i, 1], 6881)))
            })
            .collect()
    }
    fn reply(tid: &[u8], id: &Sha1Hash, nodes: &[(Sha1Hash, SocketAddr)]) -> Vec<u8> {
        let mut packed = Vec::new();
        for (id, ep) in nodes {
            packed.extend_from_slice(&id.0);
            frostwire_dht::net::write_endpoint(ep, &mut packed);
        }
        let mut r = Entry::dict();
        r.set("id", id.0).set("nodes", packed);
        let mut e = Entry::dict();
        e.set("y", "r").set("t", tid.to_vec()).set("r", r);
        e.encode()
    }

    let mut at = now();
    let (mut dht, sock) = dht();
    dht.start(at);
    let a = ep("80.0.0.1", 6881);
    dht.add_router_node(a);
    let pk = PublicKey([7; 32]);
    let target = frostwire_dht::item::item_target_id(b"", &pk);
    let first = near(&target, 0x80, 70, 82);
    let (b_id, b) = first[69];
    let second = near(&target, 0x01, 70, 83);
    let op = dht.get_mutable_item(pk, b"", at);
    // B answers last, when every other request of the first round is over
    let mut b_due = None;
    let mut b_answered = false;
    let mut events = Vec::new();
    // an hour in steps of 0.1 s
    for _ in 0..36_000 {
        for (tid, to) in queries(&mut dht, "get") {
            if to == a {
                dht.incoming_packet(sock, a, &reply(&tid, &Sha1Hash([1; 20]), &first), at);
            } else if to == b {
                b_due = Some((at + Duration::from_millis(14_500), tid));
            }
        }
        if let Some((_, tid)) = b_due.take_if(|(due, _)| *due <= at) {
            dht.incoming_packet(sock, b, &reply(&tid, &b_id, &second), at);
            b_answered = true;
        }
        dht.poll(at);
        events.extend(dht.drain_events());
        at = at + Duration::from_millis(100);
    }
    assert!(b_answered, "the scenario needs B's reply");
    assert!(done(&events, op), "the get never ended");
    assert_eq!(dht.operations_in_flight(), 0);
}

/// While our own network is down nothing can be sent. Lookups and pings end at
/// once, and no node of the routing table pays for it. A node that refuses is
/// still counted as failed.
#[test]
fn test_send_failures_do_not_count_against_the_nodes() {
    let (mut dht, socket) = dht();
    let mut rng = TestRng::new(3);
    let mut at = now();
    for i in 0..100u8 {
        let from = ep(&format!("8.{i}.1.1"), 6881);
        let table = dht.node_mut(socket).unwrap().table_mut();
        table.node_seen(rng.random_hash(), from, 50, at);
    }
    let table = |dht: &mut Dht| {
        let table = dht.node_mut(socket).unwrap().table_mut();
        let failures: u32 = table.live_nodes().map(|n| n.fail_count()).sum();
        (table.size(), failures)
    };
    dht.start(at);
    let before = table(&mut dht);
    assert_eq!(before.1, 0);

    let (mut unsent, mut pings, mut ops, mut events) = (0, 0, Vec::new(), Vec::new());
    for second in 0..60 {
        // the first half only refreshes the table with single pings
        if second >= 30 {
            ops.push(dht.get_peers(rng.random_hash(), at));
        }
        while let Some(d) = dht.poll_transmit() {
            unsent += 1;
            pings += u32::from(second < 30);
            dht.send_failed(&d, at);
        }
        events.extend(dht.drain_events());
        at = at + Duration::from_secs(1);
        dht.poll(at);
    }
    assert!(pings > 0 && unsent > pings, "{pings} of {unsent}");
    assert!(ops.iter().all(|op| done(&events, *op)));
    assert_eq!(table(&mut dht), before);

    let op = dht.get_peers(rng.random_hash(), at);
    while let Some(d) = dht.poll_transmit() {
        dht.socket_error(SocketErrorKind::ConnectionRefused, d.to, at);
    }
    assert!(done(&dht.drain_events(), op));
    assert_ne!(table(&mut dht), before);
}

/// Everything queued for sending.
fn queued(dht: &mut Dht) -> Vec<Datagram> {
    std::iter::from_fn(|| dht.poll_transmit()).collect()
}

/// A datagram that could not be sent ends the request it carries and no
/// other: not one another socket sent to the same node, not an earlier one
/// that did leave, and none at all if the datagram was a response.
#[test]
fn test_send_failure_ends_only_the_request_in_the_datagram() {
    let (mut dht, a) = dht();
    let b = dht.add_socket(ep("10.0.1.1", 6881), None, now());
    let in_flight = |dht: &mut Dht| {
        [a, b].map(|s| {
            let rpc = dht.node_mut(s).unwrap().rpc();
            rpc.num_transactions()
        })
    };
    let node = ep("8.8.8.8", 6881);

    // both sockets ask the same node; only a's datagram fails
    dht.add_node(node, now());
    let sent = queued(&mut dht);
    assert_eq!(in_flight(&mut dht), [1, 1]);
    let of_a = sent.iter().find(|d| d.socket == a).expect("a's request");
    dht.send_failed(of_a, now());
    assert_eq!(in_flight(&mut dht), [0, 1]);

    // a asks twice; the second datagram fails, the first is still answered
    dht.add_node(node, now());
    let first = queued(&mut dht);
    dht.add_node(node, now());
    let second = queued(&mut dht);
    let of_a = |sent: &[Datagram]| sent.iter().find(|d| d.socket == a).cloned().unwrap();
    assert_eq!(in_flight(&mut dht), [2, 3]);
    dht.send_failed(&of_a(&second), now());
    assert_eq!(in_flight(&mut dht), [1, 3]);
    dht.send_failed(&of_a(&second), now()); // already ended
    assert_eq!(in_flight(&mut dht), [1, 3]);
    let first = of_a(&first).payload;
    let t = decode(&first).unwrap();
    let mut reply = b"d1:rd2:id20:bbbbbbbbbbbbbbbbbbbbe1:t2:".to_vec();
    reply.extend_from_slice(t.dict_find_string_value(b"t", b""));
    reply.extend_from_slice(b"1:y1:re");
    dht.incoming_packet(a, node, &reply, now());
    assert_eq!(in_flight(&mut dht), [0, 3]);

    // a response to that node fails: no request of ours is in it
    dht.incoming_packet(b, node, PING, now());
    let response = queued(&mut dht);
    assert_eq!(response.len(), 1);
    dht.send_failed(&response[0], now());
    assert_eq!(in_flight(&mut dht), [0, 3]);
}

/// A caller's clock that counts from the Unix epoch, far from the zero of
/// any clock the crate could start for itself.
fn unix_now() -> Time {
    Time::ZERO + Duration::from_secs(1_800_000_000)
}

fn minutes(m: u64) -> Duration {
    Duration::from_secs(m * 60)
}

/// A started tracker at [`unix_now`] with the given settings and the storage
/// it builds for itself (or `storage`).
fn started(settings: DhtSettings, storage: Option<Box<dyn DhtStorage>>) -> (Dht, SocketId) {
    let builder = Dht::builder(settings).rng(Box::new(TestRng::new(7)));
    let mut dht = match storage {
        Some(s) => builder.storage(s).build(),
        None => builder.build(),
    };
    let socket = dht.add_socket(ep("10.0.0.1", 6881), None, unix_now());
    dht.start(unix_now());
    let _ = transmitted(&mut dht);
    (dht, socket)
}

/// Sends the query `q` with `args` from `from` and returns the `r` of the
/// answer.
fn ask(
    dht: &mut Dht,
    socket: SocketId,
    from: SocketAddr,
    q: &str,
    mut args: Entry,
    at: Time,
) -> Entry {
    args.set("id", [b'a'; 20]);
    let mut query = Entry::dict();
    query
        .set("y", "q")
        .set("q", q)
        .set("t", "aa")
        .set("a", args);
    let _ = transmitted(dht);
    assert!(dht.incoming_packet(socket, from, &query.encode(), at));
    let answer = transmitted(dht)
        .iter()
        .map(|p| Entry::from_node(&decode(p).expect("bencode")))
        .find(|m| m.get("r").is_some())
        .expect("a response");
    answer.get("r").expect("r").clone()
}

/// The write token in a `get_peers` or `get` response.
fn token(response: &Entry) -> Entry {
    response.get("token").expect("token").clone()
}

/// Announces `from` as a peer of `info_hash`.
fn announce(dht: &mut Dht, socket: SocketId, from: SocketAddr, info_hash: Sha1Hash, at: Time) {
    let mut args = Entry::dict();
    args.set("info_hash", info_hash.0);
    let response = ask(dht, socket, from, "get_peers", args.clone(), at);
    args.set("port", 6881).set("token", token(&response));
    ask(dht, socket, from, "announce_peer", args, at);
}

/// A stored peer lives its 45 minutes on the caller's timeline, counted from
/// the announce (not from the last timer), whether the tracker built the
/// storage itself or was given [`DefaultStorage::with_system`].
#[test]
fn test_stored_peer_expires_on_the_callers_time() {
    let explicit: Box<dyn DhtStorage> =
        Box::new(DefaultStorage::with_system(&DhtSettings::default()));
    for storage in [None, Some(explicit)] {
        let (mut dht, socket) = started(DhtSettings::default(), storage);
        let at = unix_now() + minutes(60);
        announce(&mut dht, socket, ep("4.4.4.4", 4000), Sha1Hash([1; 20]), at);
        dht.poll(at + minutes(30));
        assert_eq!(dht.storage().counters().peers, 1, "still alive");
        dht.poll(at + minutes(46));
        assert_eq!(dht.storage().counters().peers, 0, "expired");
    }
}

/// A stored item lives `item_lifetime` on the caller's timeline.
#[test]
fn test_stored_item_expires_on_the_callers_time() {
    let settings = DhtSettings {
        item_lifetime: 120 * 60,
        ..DhtSettings::default()
    };
    let (mut dht, socket) = started(settings, None);
    let from = ep("4.4.4.4", 4000);
    let at = unix_now() + minutes(60);
    let value = Entry::from("val");
    let mut args = Entry::dict();
    args.set("target", immutable_item_target_id(&value.encode()).0);
    let response = ask(&mut dht, socket, from, "get", args, at);
    let mut args = Entry::dict();
    args.set("v", value).set("token", token(&response));
    ask(&mut dht, socket, from, "put", args, at);
    dht.poll(at + minutes(119));
    assert_eq!(dht.storage().counters().immutable_data, 1, "still alive");
    dht.poll(at + minutes(122));
    assert_eq!(dht.storage().counters().immutable_data, 0, "expired");
}

/// The BEP 51 sample is rebuilt once its interval has passed on the caller's
/// timeline.
#[test]
fn test_sample_cache_refreshes_on_the_callers_time() {
    let settings = DhtSettings {
        max_infohashes_sample_count: 1,
        sample_infohashes_interval: 3600,
        ..DhtSettings::default()
    };
    let (mut dht, socket) = started(settings, None);
    let sample = |dht: &mut Dht, at: Time| {
        let mut args = Entry::dict();
        args.set("target", [2u8; 20]);
        let response = ask(
            dht,
            socket,
            ep("4.4.4.9", 4000),
            "sample_infohashes",
            args,
            at,
        );
        response.get("samples").expect("samples").clone()
    };
    let (old, new) = (Sha1Hash([1; 20]), Sha1Hash([3; 20]));
    let at = unix_now();
    announce(&mut dht, socket, ep("4.4.4.4", 4000), old, at);
    assert_eq!(sample(&mut dht, at), Entry::from(old.0.as_slice()));

    let later = at + minutes(61);
    dht.poll(later); // the first torrent's only peer has expired
    announce(&mut dht, socket, ep("4.4.4.5", 4000), new, later);
    assert_eq!(sample(&mut dht, later), Entry::from(new.0.as_slice()));
}
