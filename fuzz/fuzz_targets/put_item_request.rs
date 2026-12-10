//! Fuzzes `Node`'s incoming `put` query handler (both immutable and mutable
//! items, token verification, Ed25519 verification, CAS, stale sequence
//! numbers, partial/malformed fields, and storage), porting libtorrent's
//! `fuzzers/src/dht_put_item_request.cpp`.
//!
//! Because a random 64-byte signature or 4-byte token almost never passes
//! validation under mutation alone, this harness fetches a genuine write token
//! via `get` and signs mutable values with a cached deterministic keypair
//! unless the fuzzer input asks to corrupt the token, signature, or mutable
//! fields. A single input drives a sequence of puts against one `Dht` instance
//! so follow-up puts exercise CAS matching/mismatching and sequence updates.
#![no_main]

use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Duration;

use arbitrary::Arbitrary;
use frostwire_dht::bencode::{decode, Entry, NodeKind};
use frostwire_dht::ed25519::create_keypair;
use frostwire_dht::item::{immutable_item_target_id, item_target_id, sign_mutable_item};
use frostwire_dht::rng::TestRng;
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::time::Time;
use frostwire_dht::tracker::Dht;
use frostwire_dht::types::{PublicKey, SecretKey, SequenceNumber};
use libfuzzer_sys::fuzz_target;

fn fixed_keypair() -> &'static (PublicKey, SecretKey) {
    static KP: OnceLock<(PublicKey, SecretKey)> = OnceLock::new();
    KP.get_or_init(|| create_keypair(&[0x42; 32]))
}

#[derive(Arbitrary, Debug)]
struct PutOp {
    do_mutable: bool,
    corrupt_token: bool,
    corrupt_sig: bool,
    drop_sig: bool,
    drop_key: bool,
    bad_cas_type: bool,
    use_cas: bool,
    cas: i64,
    seq: i64,
    salt: Vec<u8>,
    value: Vec<u8>,
}

fn check_response(payload: &[u8], expected_t: &[u8]) {
    let m = decode(payload).expect("response must decode");
    assert_eq!(m.kind(), NodeKind::Dict);
    let y = m.dict_find_string_value(b"y", b"");
    assert!(matches!(y, b"r" | b"e"), "unexpected y {y:?}");
    assert_eq!(m.dict_find_string_value(b"t", b""), expected_t);
    if y == b"e" {
        let e = m.dict_find_list(b"e").expect("error reply has e list");
        assert_eq!(e.list_len(), 2);
        assert!(e.list_at(0).is_some_and(|n| n.kind() == NodeKind::Int));
        assert!(e.list_at(1).is_some_and(|n| n.kind() == NodeKind::Str));
    }
}

fuzz_target!(|ops: Vec<PutOp>| {
    if ops.is_empty() {
        return;
    }
    let mut now = Time::ZERO + Duration::from_secs(1000);
    let mut settings = DhtSettings::default();
    settings.block_ratelimit = 10_000;
    settings.upload_rate_limit = 10_000_000;
    let mut dht = Dht::builder(settings)
        .rng(Box::new(TestRng::new(7)))
        .build();
    let local: SocketAddr = "93.184.216.34:6881".parse().unwrap();
    let sock = dht.add_socket(local, Some(local.ip()), now);
    let from: SocketAddr = "198.51.100.5:6881".parse().unwrap();
    let (pk, sk) = fixed_keypair();

    for op in ops.into_iter().take(8) {
        let salt = &op.salt[..op.salt.len().min(80)];
        let val_bytes = &op.value[..op.value.len().min(1024)];
        let val_entry = Entry::Str(val_bytes.to_vec());
        let val_encoded = val_entry.encode();
        let target = if op.do_mutable {
            item_target_id(salt, pk)
        } else {
            immutable_item_target_id(&val_encoded)
        };

        // Fetch a valid write token via `get`.
        let mut get_a = Entry::dict();
        get_a.set("id", [0x11u8; 20]);
        get_a.set("target", target.0);
        let mut get_msg = Entry::dict();
        get_msg.set("a", get_a);
        get_msg.set("q", "get");
        get_msg.set("t", "g1");
        get_msg.set("y", "q");
        dht.incoming_packet(sock, from, &get_msg.encode(), now);
        let mut token = Vec::new();
        while let Some(d) = dht.poll_transmit() {
            check_response(&d.payload, b"g1");
            if let Ok(m) = decode(&d.payload) {
                if let Some(r) = m.dict_find_dict(b"r") {
                    token = r.dict_find_string_value(b"token", b"").to_vec();
                }
            }
        }
        if op.corrupt_token {
            if let Some(first) = token.first_mut() {
                *first ^= 0xff;
            } else {
                token = vec![0xde, 0xad, 0xbe, 0xef];
            }
        }

        let mut a = Entry::dict();
        a.set("id", [0x11u8; 20]);
        a.set("token", token);
        a.set("v", val_entry);
        if op.do_mutable {
            let seq = SequenceNumber(op.seq);
            a.set("seq", op.seq);
            if !op.drop_key {
                a.set("k", pk.0);
            }
            if !op.drop_sig {
                let mut sig = sign_mutable_item(&val_encoded, salt, seq, pk, sk).0;
                if op.corrupt_sig {
                    sig[0] ^= 0x01;
                }
                a.set("sig", sig);
            }
            if !salt.is_empty() {
                a.set("salt", salt.to_vec());
            }
            if op.bad_cas_type {
                a.set("cas", "invalid");
            } else if op.use_cas {
                a.set("cas", op.cas);
            }
        }
        let mut put_msg = Entry::dict();
        put_msg.set("a", a);
        put_msg.set("q", "put");
        put_msg.set("t", "p1");
        put_msg.set("y", "q");
        dht.incoming_packet(sock, from, &put_msg.encode(), now);
        while let Some(d) = dht.poll_transmit() {
            check_response(&d.payload, b"p1");
        }
        now = now + Duration::from_millis(50);
    }

    if let Some(node) = dht.node(sock) {
        node.table()
            .check_invariants()
            .expect("routing table invariants");
    }
});
