//! Tests of the tokio driver over real loopback UDP sockets (ephemeral
//! ports only). Not a libtorrent port: nothing here touches the Internet.

#![cfg(feature = "tokio-driver")]

use std::sync::Arc;
use std::time::Duration;

use frostwire_dht::announce_flags::AnnounceFlags;
use frostwire_dht::bencode::Entry;
use frostwire_dht::driver::{DhtHandle, OpError};
use frostwire_dht::ed25519::create_keypair;
use frostwire_dht::item::Item;
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::types::SequenceNumber;
use frostwire_dht::Sha1Hash;

fn settings() -> DhtSettings {
    DhtSettings {
        restrict_routing_ips: false,
        // all test nodes share 127.0.0.1, which the per-IP DoS blocker would
        // treat as one chatty peer (libtorrent's own simulations switch the
        // blocker off the same way)
        block_ratelimit: 1_000_000,
        ..DhtSettings::default()
    }
}

async fn node() -> DhtHandle {
    DhtHandle::bind(&["127.0.0.1:0".parse().unwrap()], settings())
        .await
        .expect("bind loopback")
}

/// Three nodes on loopback: the others bootstrap from the first.
async fn swarm() -> Vec<DhtHandle> {
    let a = node().await;
    let seed = a.local_addrs()[0];
    let mut all = vec![a];
    for _ in 0..2 {
        let n = node().await;
        tokio::time::timeout(Duration::from_secs(20), n.bootstrap_endpoints(vec![seed]))
            .await
            .expect("bootstrap finishes")
            .expect("bootstrap accepted");
        all.push(n);
    }
    all
}

/// Rejecting an oversized value leaves the driver ready for the next put.
#[tokio::test]
async fn test_driver_refuses_an_oversized_immutable_put() {
    let nodes = swarm().await;
    let oversized = Entry::from(vec![0; 997]);
    assert_eq!(oversized.encode().len(), 1001);
    assert_eq!(
        nodes[1].put_immutable(oversized).await,
        Err(OpError::ItemTooLarge)
    );
    let (_, acks) = nodes[1].put_immutable(Entry::from("ok")).await.unwrap();
    assert!(acks > 0);
}

/// An immutable item put through one node can be fetched through another.
#[tokio::test]
async fn test_driver_immutable_roundtrip() {
    let nodes = swarm().await;
    let v = Entry::from("loopback value");
    let (target, acks) = nodes[1].put_immutable(v.clone()).await.expect("put done");
    assert!(acks >= 1, "acknowledged by {acks}");
    let got = nodes[2].get_immutable(target).await;
    assert_eq!(got, Ok(Some(v)));
}

/// A mutable item round-trips and a newer sequence number replaces it.
#[tokio::test]
async fn test_driver_mutable_roundtrip() {
    let nodes = swarm().await;
    let (pk, sk) = create_keypair(&[7u8; 32]);
    for (seq, text) in [(1i64, "first"), (2, "second")] {
        let cb = Arc::new(move |i: &mut Item| {
            *i = Item::signed(Entry::from(text), b"s", SequenceNumber(seq), &pk, &sk)
                .expect("small item");
        });
        let acks = nodes[1].put_mutable(pk, b"s", cb).await.expect("put done");
        assert!(acks >= 1);
    }
    let item = nodes[2]
        .get_mutable(pk, b"s")
        .await
        .expect("no error")
        .expect("found");
    assert_eq!(item.value(), &Entry::from("second"));
    assert_eq!(item.seq(), SequenceNumber(2));
}

/// Announce then look up: the announcing node's port comes back.
#[tokio::test]
async fn test_driver_announce_and_get_peers() {
    let nodes = swarm().await;
    let ih = Sha1Hash([9; 20]);
    let found = nodes[1].announce(ih, 4242, AnnounceFlags::EMPTY).await;
    assert!(found.is_ok(), "the announce completed");
    let peers = nodes[2].lookup_peers(ih, Duration::from_secs(2)).await;
    assert!(peers.iter().any(|p| p.port() == 4242), "peers: {peers:?}");
}

/// State can be saved, and a direct request gets an answer.
#[tokio::test]
async fn test_driver_state_and_direct_request() {
    let nodes = swarm().await;
    let st = nodes[1].save_state().await.expect("state");
    assert_eq!(st.nids.len(), 1);
    assert!(!st.nodes.is_empty());
    let mut ping = Entry::dict();
    ping.set("q", "ping");
    let r = nodes[1]
        .direct_request(nodes[0].local_addrs()[0], ping)
        .await
        .expect("no error")
        .expect("answered");
    assert_eq!(r.get("y"), Some(&Entry::from("r")));
}

/// A request that is not a dictionary, or whose arguments are not one, can't
/// be sent: the caller gets an error and the DHT goes on. It used to panic in
/// the DHT's task, which ended the DHT for everyone.
#[tokio::test]
async fn test_driver_refuses_a_malformed_direct_request() {
    let nodes = swarm().await;
    let ep = nodes[0].local_addrs()[0];
    let mut bad_args = Entry::dict();
    bad_args.set("q", "ping").set("a", "text");
    for request in [Entry::Int(7), Entry::from("ping"), Entry::list(), bad_args] {
        assert_eq!(
            nodes[1].direct_request(ep, request.clone()).await,
            Err(OpError::InvalidRequest),
            "{request:?}"
        );
    }
    let mut ping = Entry::dict();
    ping.set("q", "ping");
    let answer = nodes[1].direct_request(ep, ping).await;
    assert!(matches!(answer, Ok(Some(_))), "still running: {answer:?}");
}

/// Two concurrent gets of one immutable target, and two concurrent puts of
/// one mutable slot, each get their own answer through the handle.
#[tokio::test]
async fn test_driver_concurrent_same_target_operations() {
    let nodes = swarm().await;
    let v = Entry::from("concurrent value");
    let (target, _) = nodes[1].put_immutable(v.clone()).await.expect("put");
    let (a, b) = tokio::join!(
        nodes[2].get_immutable(target),
        nodes[2].get_immutable(target)
    );
    assert_eq!(a, Ok(Some(v.clone())));
    assert_eq!(b, Ok(Some(v)));

    let (pk, sk) = create_keypair(&[9u8; 32]);
    let cb = |text: &'static str| {
        Arc::new(move |i: &mut Item| {
            let seq = SequenceNumber(i.seq().0.max(0) + 1);
            *i = Item::signed(Entry::from(text), b"c", seq, &pk, &sk).expect("small item");
        })
    };
    let (p1, p2) = tokio::join!(
        nodes[1].put_mutable(pk, b"c", cb("first")),
        nodes[1].put_mutable(pk, b"c", cb("second"))
    );
    assert!(p1.is_ok_and(|n| n >= 1) && p2.is_ok_and(|n| n >= 1));
    let (m1, m2) = tokio::join!(
        nodes[2].get_mutable(pk, b"c"),
        nodes[2].get_mutable(pk, b"c")
    );
    let (m1, m2) = (m1.unwrap().expect("found"), m2.unwrap().expect("found"));
    assert_eq!(m1.seq(), SequenceNumber(2));
    assert_eq!(m2.value(), &Entry::from("second"));
}

/// Shutting the handle down resolves requests that cannot complete to
/// `None` instead of hanging.
#[tokio::test]
async fn test_driver_shutdown_resolves_pending_requests() {
    let nodes = swarm().await;
    let h = nodes[1].clone();
    let pending = tokio::spawn(async move { h.get_immutable(Sha1Hash([4; 20])).await });
    tokio::time::sleep(Duration::from_millis(5)).await;
    nodes[1].shutdown();
    let r = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .expect("resolved after shutdown")
        .expect("task ok");
    // an aborted lookup reports what it has (nothing); anything that
    // cannot finish is cancelled
    assert!(matches!(r, Ok(None) | Err(OpError::Cancelled)), "{r:?}");
}

/// `lookup_peers` returns as soon as the lookup has finished, well before
/// its timeout, and the peer stream ends by itself.
#[tokio::test]
async fn test_driver_lookup_completes_before_timeout() {
    let nodes = swarm().await;
    let ih = Sha1Hash([5; 20]);
    let started = std::time::Instant::now();
    let _ = nodes[2].lookup_peers(ih, Duration::from_secs(60)).await;
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "took {:?}",
        started.elapsed()
    );
    let mut stream = nodes[2].get_peers(ih);
    let closed = tokio::time::timeout(Duration::from_secs(30), async {
        while stream.recv().await.is_some() {}
    })
    .await;
    assert!(closed.is_ok(), "the stream ended with the lookup");
}

/// Sampling and direct requests complete; a request to a silent endpoint
/// resolves to `None`.
#[tokio::test]
async fn test_driver_sample_and_direct_complete() {
    let nodes = swarm().await;
    let s = nodes[1]
        .sample_infohashes(nodes[0].local_addrs()[0], Sha1Hash([1; 20]))
        .await;
    assert!(matches!(s, Ok(Some(_))), "a sample came back");
    let mut ping = Entry::dict();
    ping.set("q", "ping");
    let silent: std::net::SocketAddr = "127.0.0.1:9".parse().unwrap();
    let r = tokio::time::timeout(
        Duration::from_secs(30),
        nodes[1].direct_request(silent, ping),
    )
    .await
    .expect("resolved");
    assert_eq!(r, Ok(None));
}

/// Far more queued puts of one slot than the cap allows: the surplus gets
/// `OpError::QueueFull`, the rest complete. (The commands reach the driver
/// task in one burst, long before the first put can finish.)
#[tokio::test]
async fn test_driver_put_queue_overflow_is_an_error() {
    let nodes = swarm().await;
    let (pk, sk) = create_keypair(&[5u8; 32]);
    let handles: Vec<_> = (0..300)
        .map(|_| {
            let h = nodes[1].clone();
            tokio::spawn(async move {
                let cb = Arc::new(move |i: &mut Item| {
                    let seq = SequenceNumber(i.seq().0.max(0) + 1);
                    *i = Item::signed(Entry::from("q"), b"", seq, &pk, &sk).expect("small item");
                });
                h.put_mutable(pk, b"", cb).await
            })
        })
        .collect();
    let mut full = 0;
    let mut ok = 0;
    for h in handles {
        match h.await.expect("task") {
            Err(OpError::QueueFull) => full += 1,
            Ok(_) => ok += 1,
            Err(e) => panic!("unexpected {e}"),
        }
    }
    assert!(full >= 200, "rejected {full}, completed {ok}");
    assert!((1..=100).contains(&ok), "completed {ok}");
}

// Compile the same loop with a controllable clock. Tokio's timer still runs
// in real time, so advancing DHT time alone cannot wake the sleeping driver.
use frostwire_dht::{
    announce_flags, bencode, dht_state, events, ip_voter, item, node_id, settings, tracker,
    traversal, types,
};
#[path = "../src/driver.rs"]
pub mod timed_driver;

mod time {
    use frostwire_dht::time::ManualClock;
    pub use frostwire_dht::time::{Clock, Time};

    pub static CLOCK: std::sync::LazyLock<ManualClock> = std::sync::LazyLock::new(ManualClock::new);

    pub struct SystemClock;

    impl SystemClock {
        pub fn new() -> Self {
            Self
        }
    }

    impl Clock for SystemClock {
        fn now(&self) -> Time {
            CLOCK.now()
        }
    }
}

/// A command waking the driver after a deadline must service the timeout
/// before the next state snapshot returns.
#[tokio::test]
async fn test_driver_busy_command_expires_silent_request() {
    let handle = timed_driver::DhtHandle::bind(&["127.0.0.1:0".parse().unwrap()], settings())
        .await
        .expect("bind driver");
    let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut ping = Entry::dict();
    ping.set("q", "ping");
    let request = handle.direct_request(silent.local_addr().unwrap(), ping);
    tokio::pin!(request);
    let mut buf = [0; 2048];
    tokio::time::timeout(Duration::from_secs(3), async {
        tokio::select! {
            result = &mut request => panic!("premature result {result:?}"),
            received = silent.recv_from(&mut buf) => { received.unwrap(); }
        }
        // The driver is asleep on a real one-second timer. Wake it with
        // a command, then use another command as a processing barrier.
        time::CLOCK.advance(frostwire_dht::rpc_manager::TIMEOUT);
        assert!(handle.save_state().await.is_some());
        assert!(handle.save_state().await.is_some());
        tokio::select! {
            biased;
            result = &mut request => assert_eq!(result, Ok(None)),
            () = std::future::ready(()) => panic!("deadline skipped during command traffic"),
        }
    })
    .await
    .expect("driver made progress");
}

async fn check_shutdown(explicit: bool) {
    let handle = node().await;
    let mut events = handle.events();
    let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut ping = Entry::dict();
    ping.set("q", "ping");
    let client = handle.clone();
    let ep = silent.local_addr().unwrap();
    let request = tokio::spawn(async move { client.direct_request(ep, ping).await });
    tokio::time::timeout(Duration::from_secs(3), async {
        silent.recv_from(&mut [0; 2048]).await.unwrap();
        if explicit {
            handle.shutdown();
            assert_eq!(request.await.unwrap(), Ok(None));
        } else {
            // Release the request's handle clone while its RPC remains active.
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
        }
        drop(handle);
        let mut terminals = 0;
        while let Ok(event) = events.recv().await {
            if matches!(
                event,
                events::Event::OperationDone { .. } | events::Event::OperationCancelled { .. }
            ) {
                terminals += 1;
            }
        }
        assert_eq!(terminals, 1);
    })
    .await
    .expect("driver shut down");
}

/// Explicit shutdown resolves the waiter and broadcasts exactly one terminal event.
#[tokio::test]
async fn test_driver_shutdown_broadcasts_terminal_event() {
    check_shutdown(true).await;
}

/// A subscriber outliving the final handle receives the terminal event.
#[tokio::test]
async fn test_driver_last_handle_broadcasts_terminal_event() {
    check_shutdown(false).await;
}

/// A request the operating system refuses to send fails at once instead of
/// waiting 15 s for an answer. Sending to the broadcast address is refused
/// without `SO_BROADCAST`, so nothing leaves the machine.
#[tokio::test]
async fn test_driver_send_error_fails_the_request_at_once() {
    let to: std::net::SocketAddr = "255.255.255.255:6881".parse().unwrap();
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(probe.send_to(b"x", to).is_err(), "the OS refuses to send");
    let n = node().await;
    tokio::time::timeout(Duration::from_secs(5), n.bootstrap_endpoints(vec![to]))
        .await
        .expect("the bootstrap ends without waiting for the timeout")
        .expect("bootstrap accepted");
}

/// A driver bound to the wildcard address learns its external address from
/// the nodes that answer it and takes a node ID that is valid for it. Linux
/// only: the voters must be in different networks, and other systems have
/// just 127.0.0.1.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_driver_derives_its_id_from_the_reported_address() {
    use frostwire_dht::bencode::decode;
    use frostwire_dht::events::Event;
    use frostwire_dht::node_id::verify_id;

    let us = "8.8.4.4".parse().unwrap();
    let mut nodes = Vec::new();
    for net in 1..=3u8 {
        let sock = tokio::net::UdpSocket::bind((std::net::Ipv4Addr::new(127, 0, net, 1), 0));
        let sock = sock.await.unwrap();
        nodes.push(sock.local_addr().unwrap());
        tokio::spawn(async move {
            let mut buf = [0; 1500];
            while let Ok((n, from)) = sock.recv_from(&mut buf).await {
                let request = decode(&buf[..n]).unwrap();
                let mut r = Entry::dict();
                r.set("id", [net; 20]);
                let mut reply = Entry::dict();
                reply
                    .set("y", "r")
                    .set("t", request.dict_find_string_value(b"t", b"").to_vec())
                    .set("ip", vec![8, 8, 4, 4, 0, 80])
                    .set("r", r);
                sock.send_to(&reply.encode(), from).await.unwrap();
            }
        });
    }
    let n = DhtHandle::bind(&["0.0.0.0:0".parse().unwrap()], settings())
        .await
        .unwrap();
    let mut events = n.events();
    let id = |s: &frostwire_dht::dht_state::DhtState| s.nids[0].1;
    assert!(!verify_id(&id(&n.save_state().await.unwrap()), us));
    tokio::time::timeout(Duration::from_secs(20), n.bootstrap_endpoints(nodes))
        .await
        .expect("bootstrap finishes")
        .expect("bootstrap accepted");
    assert!(verify_id(&id(&n.save_state().await.unwrap()), us));
    while let Ok(ev) = events.try_recv() {
        assert!(!matches!(ev, Event::ExternalAddressVote { .. }));
    }
}

/// Whether this host has IPv6 at all.
fn has_ipv6() -> bool {
    std::net::UdpSocket::bind("[::1]:0").is_ok()
}

/// The IPv4 and the IPv6 wildcard can share a port, whichever comes first.
#[tokio::test]
async fn test_driver_wildcards_of_both_families_share_a_port() {
    if !has_ipv6() {
        return;
    }
    for hosts in [["0.0.0.0", "[::]"], ["[::]", "0.0.0.0"]] {
        // another program may hold the second address: try some ports
        let mut bound = Err(std::io::ErrorKind::AddrInUse.into());
        for _ in 0..10 {
            let free = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
            let port = free.local_addr().unwrap().port();
            drop(free);
            let addrs = hosts.map(|h| format!("{h}:{port}").parse().unwrap());
            bound = DhtHandle::bind(&addrs, settings()).await;
            if bound.is_ok() {
                break;
            }
        }
        let n = bound.unwrap_or_else(|e| panic!("{hosts:?}: {e}"));
        assert_eq!(n.local_addrs().len(), 2);
    }
}

/// The reader must drain an oversized datagram without starting a backoff.
/// A runtime without timers makes any attempt to sleep panic, even on Windows
/// where a short receive buffer would have turned the packet into an error.
#[test]
fn test_driver_oversized_datagram_needs_no_timer() {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap()
        .block_on(async {
            let sock = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
            let addr = sock.local_addr().unwrap();
            sock.send_to(&[0; 3000], addr).await.unwrap();
            sock.readable().await.unwrap();

            // Poll until the reader needs another packet. Neither the queue
            // nor the socket should still contain the oversized one.
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let reader = timed_driver::reader(tracker::SocketId(0), Arc::clone(&sock), tx);
            tokio::select! {
                biased;
                () = reader => panic!("reader stopped"),
                () = std::future::ready(()) => {}
            }
            assert!(rx.is_empty());
            let err = sock.try_recv_from(&mut [0; 3000]).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        });
}

/// An oversized datagram must be discarded even if its first 2048 bytes
/// form a valid ping. The following ping at the limit must get the first reply.
#[tokio::test]
async fn test_driver_drops_oversized_datagrams_before_the_next_ping() {
    let n = node().await;
    let probe = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    probe.connect(n.local_addrs()[0]).await.unwrap();

    let mut args = Entry::dict();
    args.set("id", [b'a'; 20]);
    let mut ping = Entry::dict();
    ping.set("a", args)
        .set("q", "ping")
        .set("t", "aa")
        .set("y", "q");
    // The padding field adds "1:p" and a four-digit length plus a colon.
    ping.set("p", vec![0; 2048 - ping.encode().len() - 8]);
    let mut oversized = ping.encode();
    assert_eq!(oversized.len(), 2048);
    oversized.push(b'e');
    probe.send(&oversized).await.unwrap();

    ping.set("t", "bb");
    probe.send(&ping.encode()).await.unwrap();
    let mut buf = [0; 2048];
    let len = tokio::time::timeout(Duration::from_secs(10), probe.recv(&mut buf))
        .await
        .expect("the ping at the limit gets a reply")
        .unwrap();
    let reply = bencode::decode(&buf[..len]).unwrap();
    assert_eq!(reply.dict_find_string_value(b"y", b""), b"r");
    assert_eq!(reply.dict_find_string_value(b"t", b""), b"bb");
}

/// A node on the IPv6 wildcard answers IPv6 and never hears IPv4.
#[tokio::test]
async fn test_driver_ipv6_socket_is_ipv6_only() {
    const PING: &[u8] = b"d1:ad2:id20:aaaaaaaaaaaaaaaaaaaae1:q4:ping1:t2:aa1:y1:qe";
    if !has_ipv6() {
        return;
    }
    let n = DhtHandle::bind(&["[::]:0".parse().unwrap()], settings())
        .await
        .unwrap();
    let port = n.local_addrs()[0].port();
    let answered = |from: &'static str, to: &'static str, wait: Duration| async move {
        let probe = tokio::net::UdpSocket::bind(from).await.unwrap();
        // refused at once on some systems, which is as good as silence
        let _ = probe.send_to(PING, format!("{to}:{port}")).await;
        let mut buf = [0; 1500];
        let reply = tokio::time::timeout(wait, probe.recv_from(&mut buf)).await;
        matches!(reply, Ok(Ok(_)))
    };
    assert!(answered("[::1]:0", "[::1]", Duration::from_secs(10)).await);
    assert!(!answered("127.0.0.1:0", "127.0.0.1", Duration::from_secs(1)).await);
    assert!(answered("[::1]:0", "[::1]", Duration::from_secs(10)).await);
}

/// Lookups started faster than the driver takes them do not pile up: past
/// 1024 the stream ends at once. What was queued runs, waiting methods get
/// their turn, and a shutdown always gets through.
#[tokio::test]
async fn test_driver_command_queue_is_bounded() {
    use tokio::sync::mpsc::error::TryRecvError;
    let n = node().await;
    // no await here, so the driver's task takes nothing
    let mut streams: Vec<_> = (0..3000u32)
        .map(|i| n.get_peers(Sha1Hash::of(&i.to_be_bytes())))
        .collect();
    let refused = streams
        .iter_mut()
        .filter_map(|s| s.try_recv().err())
        .filter(|e| *e == TryRecvError::Disconnected)
        .count();
    assert_eq!(refused, 3000 - 1024);
    let wait = Duration::from_secs(20);
    let state = tokio::time::timeout(wait, n.save_state()).await;
    assert!(state.expect("it gets a place").is_some());

    let _streams: Vec<_> = (0..3000u32)
        .map(|i| n.get_peers(Sha1Hash::of(&i.to_be_bytes())))
        .collect();
    n.shutdown();
    let state = tokio::time::timeout(wait, n.save_state()).await;
    assert!(state.expect("the driver has stopped").is_none());
}

/// Shutting down releases everyone waiting for a place in the command queue,
/// also when places were handed to futures nobody polls any more.
#[tokio::test]
async fn test_driver_shutdown_with_a_full_queue_leaves_nobody_waiting() {
    let n = node().await;
    let _streams: Vec<_> = (0..1024u32)
        .map(|i| n.get_peers(Sha1Hash::of(&i.to_be_bytes())))
        .collect();
    let mut stalled: Vec<_> = (0..1024).map(|_| Box::pin(n.save_state())).collect();
    for f in &mut stalled {
        tokio::select! {
            biased;
            _ = f => panic!("the queue is full"),
            () = std::future::ready(()) => {}
        }
    }
    n.shutdown();
    let state = tokio::time::timeout(Duration::from_secs(20), n.save_state()).await;
    assert!(state.expect("the driver has stopped").is_none());
}
