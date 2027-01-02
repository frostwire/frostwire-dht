# Porting plan and status

Source of truth: libtorrent `RC_2_1`, synced to commit
`5a3b1433d5201c06b03593309858d35d9356a847`, BSD-3-Clause. Each module
names the libtorrent files it ports. The [crate docs](../src/lib.rs)
identify the synced commit. Architecture and rationale:
[ARCHITECTURE.md](ARCHITECTURE.md). Machine-checked 100% parity ledger
(files, `TORRENT_TEST` cases, and fuzz targets): [PARITY.md](PARITY.md).
Status values: `done` (implemented, documented, tested), `todo`, `n/a` (no
Rust counterpart, with the reason).

## Ground rules for porters

* Read `skills/rust-engineer.md` first; also `rust-concurrency-patterns.md`,
  `rust-fuzzing.md`, `rust-criterion-benchmarking.md`,
  `rust-performance-reviewer.md` as relevant.
* Every public item is documented to manual grade: what it does, why, the
  invariants, failure modes, and the libtorrent function it corresponds to.
* Tests live in `tests/` (never `#[cfg(test)]` in `src/`). Port libtorrent's
  test cases faithfully under snake_case names, each with a doc comment
  naming the original `TEST_CASE`. Any bug found gets a regression test.
* Use `frostwire_dht::testing` (the `mock_socket`/`msg_args` port) so tests
  read like `test_dht.cpp`; extend it in a *new* file if you need more, so
  work packages do not conflict in `src/testing.rs`.
* Everything untrusted-input-facing gets a fuzz target (WP2: reply parsing
  of every traversal; WP3: `dht_state` loader, item verification, storage op
  sequences; WP4: whole-node `incoming` datagram fuzz and an op-sequence
  fuzzer driving `Node` against `MockSocket`). Commit corpora; crashes become
  named regression tests.
* Run `make ci` and (for fuzz changes) `make fuzz-build fuzz-replay` before
  every push. Commit granularly to `master`; no branches.
* Module declarations for every work package are **already in `lib.rs`**
  as placeholder files, so packages never edit `lib.rs`. Replace the
  placeholder with the implementation. Add dependencies to `Cargo.toml` only
  in your own commit and keep MSRV 1.88 (`make msrv`).

## Work packages

| WP | Scope | Owns (files) | Depends on |
|----|-------|--------------|------------|
| foundation | bencode, node IDs/BEP 42, net encodings, settings, message model, `Transport`/`Clock`/`Rng`, test harness | done, see below | - |
| **WP1** | routing table with replacement buckets, node entries | `node_entry.rs`, `routing_table.rs`, `tests/{routing_table,node_entry}.rs` | foundation only |
| **WP2** | rpc manager, observers, every traversal | `observer.rs`, `rpc_manager.rs`, `traversal/*`, `ctx.rs`, `tests/{rpc_manager,traversal}.rs` | WP1 interface (a fake works until it lands) |
| **WP3** | storage, BEP 44 items, ed25519, DoS blocker, state, bloom filter | `storage.rs`, `item.rs`, `ed25519.rs`, `dos_blocker.rs`, `dht_state.rs`, `bloom_filter.rs`, `announce_flags.rs`, tests | foundation only |
| **WP4** | node (query handlers), tracker, events, tokio driver, integration and simulation tests | `node.rs`, `tracker.rs`, `events.rs`, `driver.rs`, `tests/{dht_node,dht_tracker,sim_dht}.rs` | WP1-3 interfaces; may start against the stubs below |

### Interfaces between packages

These signatures are the contract. A package may add methods but must not
change these without telling the others. Types in `code` are Rust; "ports"
names the libtorrent member.

**WP1 -> WP2, WP4: `RoutingTable` and `NodeEntry`** (landed; the code is the
reference, this is the summary. Changes from the first sketch are marked
*changed*.)

```rust
pub struct NodeEntry {            // node_entry
    pub last_queried: Time /* ZERO = never */, pub id: NodeId, pub endpoint: SocketAddr,
    pub rtt: u16 /* RTT_UNKNOWN = 0xffff */, pub timeout_count: u8 /* NEVER_PINGED = 0xff */,
    pub verified: bool,
}
impl NodeEntry {
    pub fn new(id: NodeId, ep: SocketAddr, rtt: u16, pinged: bool) -> Self; // last_queried = ZERO
    /// changed (new): like `new`, but a pinged entry gets last_queried = now (libtorrent reads the clock here)
    pub fn new_at(id: NodeId, ep: SocketAddr, rtt: u16, pinged: bool, now: Time) -> Self;
    pub fn unknown_id(ep: SocketAddr) -> Self;               // node_entry(ep)
    pub fn pinged(&self) -> bool; pub fn confirmed(&self) -> bool; pub fn fail_count(&self) -> u32;
    pub fn set_pinged(&mut self); pub fn timed_out(&mut self); pub fn reset_fail_count(&mut self);
    pub fn update_rtt(&mut self, rtt: u16);
    pub fn ep(&self) -> SocketAddr; pub fn addr(&self) -> IpAddr; pub fn port(&self) -> u16;
    /// changed: not `Ord` (libtorrent's operator< looks at (verified, rtt) only, so it is not
    /// consistent with Eq); `a.is_better_than(&b)` is `a < b`, `quality_cmp` the three-way form.
    pub fn is_better_than(&self, other: &Self) -> bool;
}

pub struct RoutingTable { /* ... */ }
impl RoutingTable {
    pub fn new(id: NodeId, protocol: Protocol, bucket_size: usize, settings: &DhtSettings) -> Self; // panics unless bucket_size is a power of two
    pub fn try_new(..same..) -> Result<Self, RoutingTableError>;
    pub fn id(&self) -> NodeId;            pub fn protocol(&self) -> Protocol;
    /// changed: takes `now` (re-adds every node, and add_node needs the clock)
    pub fn set_id(&mut self, id: NodeId, now: Time);          // update_node_id
    /// changed (new): the table keeps a COPY of the settings (libtorrent keeps a reference to the live
    /// session_settings). Node must call this whenever settings change.
    pub fn set_settings(&mut self, s: &DhtSettings);
    /// changed (new): `dht_observer::get_dht_ip_filter` + `apply_filter_to_dht`; closure returns true = blocked.
    pub fn set_ip_filter(&mut self, f: Option<IpFilter>);
    pub fn node_seen(&mut self, id: NodeId, ep: SocketAddr, rtt: u16, now: Time) -> bool;
    pub fn add_node(&mut self, e: NodeEntry, now: Time) -> bool;
    pub fn heard_about(&mut self, id: NodeId, ep: SocketAddr, now: Time);
    pub fn node_failed(&mut self, id: &NodeId, ep: SocketAddr);       // changed: id by reference
    pub fn add_router_node(&mut self, ep: SocketAddr); pub fn router_nodes(&self) -> impl Iterator<Item = &SocketAddr>;
    /// count == 0 means bucket_size. Result is NOT sorted (libtorrent only selects the closest of the last bucket).
    pub fn find_node(&self, target: &NodeId, opts: FindNodeOptions, count: usize) -> Vec<NodeEntry>;
    /// libtorrent's next_refresh() returns a pointer; here the stamped entry and its bucket index.
    /// Tick with a clock that starts after Time::ZERO (ZERO means "never queried").
    pub fn next_refresh(&mut self, now: Time) -> Option<(NodeEntry, usize)>;
    pub fn size(&self) -> (usize, usize, usize);   // (nodes, replacements, confirmed)
    pub fn depth(&self) -> usize;                  // 0 for an empty table (libtorrent: -1, and stuck there; see below)
    pub fn bucket_size(&self) -> usize;            // k;  the per-bucket count is `bucket_len(i)` (changed: renamed)
    pub fn bucket_limit(&self, bucket: usize) -> usize; pub fn is_full(&self, bucket: usize) -> bool;
    pub fn num_active_buckets(&self) -> usize;     pub fn buckets(&self) -> &[Bucket];
    pub fn num_global_nodes(&self) -> u64;
    pub fn for_each_node(&self, live: impl FnMut(&NodeEntry), replacements: impl FnMut(&NodeEntry));
    pub fn for_each_entry(&self, f: impl FnMut(&NodeEntry));   // libtorrent's one-callback for_each_node
    pub fn live_nodes(&self) -> impl Iterator<Item = &NodeEntry>; pub fn replacement_nodes(&self) -> ...;
    pub fn status(&self) -> Vec<BucketStatus>;     // dht_routing_bucket alert data; status_into() is libtorrent's exact accumulating form
    pub fn native_address / native_endpoint(..);
    pub fn check_invariants(&self) -> Result<(), InvariantError>;  // tests and fuzzing
    pub fn print_state(&self, now: Time) -> String; pub fn write_state(&self, out: &mut dyn fmt::Write, now: Time) -> fmt::Result;
}
// libtorrent has no increment_out_message / increment_message_count at this commit: not ported.
pub fn classify_prefix(bucket_idx: usize, last_bucket: bool, bucket_size: usize, nid: &NodeId) -> u8;
pub fn mostly_verified_nodes(bucket: &[NodeEntry]) -> bool;
pub fn compare_ip_cidr(lhs: IpAddr, rhs: IpAddr) -> bool;
pub fn all_in_same_bucket(b: &[NodeEntry], id: &NodeId, bucket_index: usize) -> bool;
pub fn replace_node_impl(e: &NodeEntry, b: &mut [NodeEntry], ips: &mut IpSet, bucket_index: usize,
                         bucket_size_limit: usize, last_bucket: bool,
                         prefer_verified_node_ids: bool) -> AddNodeStatus;
```

Unlike libtorrent RC_2_1, which limits peers per IPv6 `/56` only,
`DefaultStorage` also limits each IPv4 address to 16 peers per info-hash.
One host can announce many ports with the same write token. Users sharing
an IPv4 address through carrier NAT or a VPN share those 16 slots.

A libtorrent bug found by WP3: `dht_storage.cpp` (lines 279 and 629,
`aux::random(candidates--) > to_pick`) draws from the inclusive range
`0..=candidates`, so a peer or info-hash is picked with probability
`(to_pick + 1) / (candidates + 1)` instead of `to_pick / candidates`, biasing
`get_peers` and BEP 51 samples towards the front of the sorted lists. Fixed
here (uniform draw, same guarantee of exactly `to_pick` picks; selection is
local so interoperability is unaffected); regression tests
`test_get_peers_pick_is_uniform` and `test_infohashes_sample_pick_is_uniform`.
Not a bug but misleading: `dos_blocker.cpp` line 70 says a banned node is
ignored "until it's silent for 5 minutes", while the ban is a fixed length
from the packet that tripped it; kept, comment corrected in our rustdoc.

A libtorrent bug found while porting: `routing_table::depth()` stores `-1` in its
cached `m_depth` when called on an empty table and then returns it forever
(the early return for negative values never recomputes), even after nodes
arrive. `node::tick` calls `depth()` before the first node exists, so the
"rebootstrap while depth < 4" check is permanently true and the node re-runs
its self-bootstrap every ten minutes. Fixed here (the cache never goes
negative); regression test `test_depth_recovers_after_empty_table`.

A second libtorrent bug (found by the `routing_table_ops` fuzzer): after
splitting the last bucket, `routing_table::add_node` erases the new bucket
"if none of the nodes ended up in it" but only checks `live_nodes`; a new
bucket holding only replacements is erased with them and their addresses
stay in `m_ips` forever (with the default `dht_restrict_routing_ips` such an
IP can then never be added again). Fixed here by also requiring the
replacement cache to be empty; regression test
`test_split_does_not_drop_a_new_bucket_holding_only_replacements`.

**WP2 -> WP4: the traversal family and `NodeCtx`** (revised by WP2: the
first sketch did not survive the borrow checker, see "why" below)

```rust
/// What a traversal may touch while handling an event; built by Node per call.
pub struct NodeCtx<'a> {
    pub now: Time, pub id: NodeId, pub protocol: Protocol,
    pub settings: &'a DhtSettings,
    pub table: &'a mut dyn TableOps,                // WP1's RoutingTable implements it (impl lives in routing_table.rs)
    pub rpc: &'a mut RpcManager,                    // transaction table + observer arena
    pub transport: &'a mut dyn Transport,
    pub rng: &'a mut dyn Rng,
    pub events: &'a mut Vec<Event>,                 // events.rs
    pub id_secret: IdSecret,                        // make_id_secret for the bootstrap target
    /* private: ip filter, follow-up traversal queue, ping queue */
}
impl NodeCtx<'_> {
    pub fn new(now, id, protocol, settings, table, rpc, transport, rng, events, id_secret) -> NodeCtx;
    pub fn with_ip_filter(self, blocked: &dyn Fn(IpAddr) -> bool) -> NodeCtx; // apply_filter_to_dht
    // rpc_manager operations (methods here because `ctx.rpc.invoke(ctx, ..)` would borrow twice):
    pub fn invoke(&mut self, e: Entry, target: SocketAddr, obs: ObserverId) -> bool;
    pub fn invoke_detached(&mut self, kind: ObserverKind /*Ping|Announce*/, id: NodeId, target: SocketAddr, e: Entry) -> bool;
    pub fn rpc_incoming(&mut self, from: SocketAddr, msg: &Node<'_>) -> Incoming; // Ignored | Failed(obs) | Reply{observer,id,rtt}
    pub fn rpc_tick(&mut self) -> TickOutcome;      // low level; Traversals::tick wraps it
    pub fn rpc_unreachable(&mut self, ep: SocketAddr) -> Option<ObserverId>;
    pub fn take_pings(&mut self) -> Vec<SocketAddr>; // bootstrap::done's node.add_node(ep); node pings each
}
pub trait TableOps {                                // the methods traversals call on routing_table
    fn bucket_size(&self) -> usize;
    fn heard_about(&mut self, id: NodeId, ep: SocketAddr, now: Time);
    fn node_failed(&mut self, id: NodeId, ep: SocketAddr);
    fn node_seen(&mut self, id: NodeId, ep: SocketAddr, rtt: u16, now: Time) -> bool;
    fn closest_including_failed(&self, target: &NodeId) -> Vec<(NodeId, SocketAddr)>;
    fn router_nodes(&self) -> Vec<SocketAddr>;
}
pub struct RpcManager { .. }   // RpcManager::new(our_id), update_node_id, add_our_id, num_allocated_observers, our_id
pub struct TraversalId(pub u64);
pub trait Traversal: Send { /* name, algo, new_observer, start, invoke, done, on_reply, on_timeout, on_short_timeout */ }
/// The arena the node owns; routes every event to the right traversal.
pub struct Traversals { .. }
impl Traversals {
    pub fn new() -> Self;
    pub fn spawn(&mut self, ctx: &mut NodeCtx<'_>, t: Box<dyn Traversal>) -> TraversalId;
    /// Handles y=r / y=e: rpc match, observer.reply/timeout, then table.node_seen.
    /// Some(id) = node_seen asked for a refresh of that node.
    pub fn incoming(&mut self, ctx: &mut NodeCtx<'_>, from: SocketAddr, msg: &Node<'_>) -> Option<NodeId>;
    pub fn tick(&mut self, ctx: &mut NodeCtx<'_>) -> Duration;      // rpc timeouts; delay to next tick
    pub fn unreachable(&mut self, ctx: &mut NodeCtx<'_>, ep: SocketAddr);
    pub fn status(&self, ctx: &NodeCtx<'_>) -> Vec<LookupStatus>;
    /// ~rpc_manager: abort every outstanding request, send nothing more, ignore responses.
    pub fn shutdown(&mut self, ctx: &mut NodeCtx<'_>);
}
// Constructors Node (WP4) calls (each returns a Box<dyn Traversal> for `Traversals::spawn`):
//   bootstrap, get_peers/announce, get_item_*, put_item_*, sample_infohashes, direct_request  (module docs list exact signatures)
// Results flow back as Events pushed on ctx.events, never as callbacks.
```

Why: `ctx.rpc.invoke(ctx, ..)` borrows `ctx` twice, so the rpc operations that
need the socket, settings and rng are methods of `NodeCtx`; `RpcManager` is
the state. The table is a trait object so traversals do not depend on the
routing table's layout (and can be fuzzed against a fake). Observers live in
an arena inside `RpcManager` (reference counted, like libtorrent's
`shared_ptr<observer>`); a traversal is dropped when it is done and its last
observer is freed.

**WP3 -> WP2, WP4: `DhtStorage`, `Item`, `DhtState`, `AnnounceFlags`** (landed; the code is the contract, summarized here)

```rust
// announce_flags.rs: no bitflags crate
pub struct AnnounceFlags(u8)  // consts SEED, IMPLIED_PORT, SSL_TORRENT, EMPTY; |, &, contains(), bits()

// storage.rs
pub trait DhtStorage: Send {                                    // dht_storage_interface
    fn set_time(&mut self, now: Time) {}                        // provided; the owner's clock
    fn update_node_ids(&mut self, ids: &[NodeId]);
    fn get_peers(&self, info_hash: &Sha1Hash, noseed: bool, scrape: bool, requester: IpAddr,
                 reply: &mut Entry) -> bool;                    // true = "full": token only for known requesters
    fn announce_peer(&mut self, info_hash: &Sha1Hash, endpoint: SocketAddr, name: &str, seed: bool);
    fn get_immutable_item(&self, target: &Sha1Hash, item: &mut Entry) -> bool;
    fn put_immutable_item(&mut self, target: &Sha1Hash, buf: &[u8], addr: IpAddr);
    fn get_mutable_item_seq(&self, target: &Sha1Hash) -> Option<SequenceNumber>;
    fn get_mutable_item(&self, target: &Sha1Hash, seq: SequenceNumber, force_fill: bool,
                        item: &mut Entry) -> bool;
    fn put_mutable_item(&mut self, target: &Sha1Hash, buf: &[u8], sig: &Signature, seq: SequenceNumber,
                        pk: &PublicKey, salt: &[u8], addr: IpAddr);
    fn get_infohashes_sample(&mut self, item: &mut Entry) -> usize;
    fn tick(&mut self, now: Time);
    fn counters(&self) -> StorageCounters;                      // { torrents, peers, immutable_data, mutable_data }
    fn set_settings(&mut self, settings: &DhtSettings) {}       // provided; libtorrent holds a live reference instead
}
pub struct DefaultStorage;
impl DefaultStorage {
    pub fn new(settings: &DhtSettings, clock: Box<dyn Clock + Send + Sync>, rng: Box<dyn Rng + Send>) -> Self;
    pub fn with_system(settings: &DhtSettings) -> Self;         // SystemClock until set_time; OS random
    pub fn mutable_item_salt(&self, target: &Sha1Hash) -> Option<&[u8]>;
}
```

* The storage owns its `Clock` (announce/put timestamps) and `Rng` (peer and sample selection),
  because `get_peers` is `&self` and `announce_peer`/`put_*` take no `now`; `tick(now)` takes it
  explicitly. The tracker calls `set_time(now)` before a node uses the storage. Use a clone of the same `ManualClock` in tests. **The node must call
  `set_settings` whenever its `DhtSettings` change** (libtorrent's storage reads them live).
* `get_peers` on an unknown torrent leaves `reply` untouched (libtorrent's tests only observe empty
  entries because C++ `operator[]` creates them). `name` is `&str`, truncated to 100 bytes at a char boundary.

```rust
// item.rs
pub fn item_target_id(salt: &[u8], pk: &PublicKey) -> Sha1Hash;      // mutable
pub fn immutable_item_target_id(v: &[u8]) -> Sha1Hash;               // item_target_id(span)
pub fn signing_payload(v: &[u8], salt: &[u8], seq: SequenceNumber) -> Vec<u8>;
pub fn verify_mutable_item(v: &[u8], salt: &[u8], seq: SequenceNumber, pk: &PublicKey, sig: &Signature) -> bool;
pub fn sign_mutable_item(v: &[u8], salt: &[u8], seq: SequenceNumber, pk: &PublicKey, sk: &SecretKey) -> Signature;
pub struct Item;  // new/for_key/immutable/immutable_from_node/signed/from_signed_entry/from_signed_node,
                  // value()/pk()/sig()/seq()/salt()/is_mutable()/is_empty()/target()
// ed25519.rs: create_seed(&mut dyn Rng), create_keypair(&Seed), sign, verify, add_scalar_public/_secret, key_exchange
// dos_blocker.rs
impl DosBlocker { pub fn new() -> Self; pub fn incoming(&mut self, addr: IpAddr, now: Time) -> bool;
    pub fn incoming_decision(..) -> DosDecision /* Allow | Block | Ban{count, window_ms} */;
    pub fn set_rate_limit(&mut self, i32); pub fn set_block_timer(&mut self, i32); }
// dht_state.rs
pub struct DhtState { pub nids: Vec<(IpAddr, NodeId)>, pub nodes: Vec<SocketAddr>, pub nodes6: Vec<SocketAddr> }
impl DhtState { pub fn load(&[u8]) -> Result<Self, DecodeError>; pub fn encode(&self) -> Vec<u8>; pub fn clear(&mut self) }
pub fn read_dht_state(e: &Node<'_>) -> DhtState;  pub fn save_dht_state(s: &DhtState) -> Entry;
// bloom_filter.rs: BloomFilter<const N: usize>, hash_address(IpAddr) -> Sha1Hash, count_zero_bits
```

**WP4 owns `Event` and the public `Dht` API** (`events.rs`, `tracker.rs`).
WP2 pushes results as events: `Event::GetPeersReply { target, peers }`,
`Event::GetItemDone { target, item, authoritative }`, `Event::PutDone { target, responses }`,
`Event::SampleInfohashes { from, interval, num, samples, nodes }`,
`Event::DirectResponse { token, reply }`,
`Event::BootstrapDone`; WP4 may add variants but not rename these. Until WP4
lands `events.rs`, WP2 defines a minimal `Event` in `events.rs` itself
(the file is theirs to start; WP4 extends it).

**Dependency order for parallel work.** WP1 and WP3 depend only on the
foundation and can finish independently. WP2 needs `RoutingTable` only
through the methods above: until WP1 lands it may use a 40-line fake
implementing the same method set in `tests/`. WP4 can write `Node`
against the interfaces and the `MockSocket` while WP1-3 finish, then
integrate; the final wiring and the `test_dht.cpp` node-level cases are
WP4's.


## Source files

| libtorrent | Rust | WP | status | notes |
|---|---|---|---|---|
| `include/libtorrent/kademlia/node_id.hpp + src/kademlia/node_id.cpp` | `src/node_id.rs, src/sha1_hash.rs` | foundation | done |  |
| `src/kademlia/msg.cpp + msg.hpp` | `src/msg.rs` | foundation | done | `verify_message`, message model (`Query`, `MessageType`, `Want`, `ErrorCode`) |
| `include/libtorrent/kademlia/io.hpp + socket_io.hpp` | `src/net.rs` | foundation | done | compact endpoints/nodes, `is_local` |
| `include/libtorrent/kademlia/types.hpp` | `src/types.rs` | foundation | done | `PublicKey`, `SecretKey`, `Signature`, `SequenceNumber` |
| `src/kademlia/dht_settings.cpp + dht_settings.hpp` | `src/settings.rs` | foundation | done | `DhtSettings`, `read_dht_settings`, `save_dht_settings` |
| `src/bdecode.cpp, src/entry.cpp, bencode.hpp (not in kademlia/)` | `src/bencode/` | foundation | done | decoder, encoder |
| `socket_manager (node.hpp)` | `src/transport.rs` | foundation | done | `Transport` |
| `aux::time_now, aux::random` | `src/time.rs, src/rng.rs` | foundation | done | `Time`, `Clock`, `Rng` |
| `test/test_dht.cpp helpers (mock_socket, msg_args, ...)` | `src/testing.rs` | foundation | done | harness |
| `include/libtorrent/kademlia/node_entry.hpp + src/kademlia/node_entry.cpp` | `src/node_entry.rs` | WP1 | done | `NodeEntry`; `new_at` takes the clock, `is_better_than` replaces `operator<` |
| `include/libtorrent/kademlia/routing_table.hpp + src/kademlia/routing_table.cpp` | `src/routing_table.rs` | WP1 | done | replacement buckets, extended table, IP restriction (`compare_ip_cidr`), `classify_prefix`, `mostly_verified_nodes`, refresh scheduling |
| `include/libtorrent/kademlia/observer.hpp` | `src/observer.rs` | WP2 | done | request record in the rpc manager arena |
| `include/libtorrent/kademlia/rpc_manager.hpp + src/kademlia/rpc_manager.cpp` | `src/rpc_manager.rs` | WP2 | done | transaction table, timeouts, `unreachable` |
| `include/libtorrent/kademlia/traversal_algorithm.hpp + .cpp` | `src/traversal/algorithm.rs` | WP2 | done |  |
| `include/libtorrent/kademlia/find_data.hpp + .cpp` | `src/traversal/find_data.rs` | WP2 | done |  |
| `include/libtorrent/kademlia/get_peers.hpp + .cpp` | `src/traversal/get_peers.rs` | WP2 | done | incl. BEP 33 scrape reply parsing |
| `include/libtorrent/kademlia/get_item.hpp + .cpp` | `src/traversal/get_item.rs` | WP2 | done | BEP 44 get |
| `include/libtorrent/kademlia/put_data.hpp + .cpp` | `src/traversal/put_data.rs` | WP2 | done | BEP 44 put, announce_peer |
| `include/libtorrent/kademlia/sample_infohashes.hpp + .cpp` | `src/traversal/sample_infohashes.rs` | WP2 | done | BEP 51 |
| `include/libtorrent/kademlia/direct_request.hpp` | `src/traversal/direct_request.rs` | WP2 | done |  |
| `include/libtorrent/kademlia/refresh.hpp + src/kademlia/refresh.cpp (refresh, bootstrap)` | `src/traversal/refresh.rs` | WP2 | done | moved from WP1: a traversal subclass |
| `include/libtorrent/kademlia/dht_storage.hpp + src/kademlia/dht_storage.cpp` | `src/storage.rs` | WP3 | done | `DhtStorage` trait + `DefaultStorage`, BEP 33 bloom filters, token-less |
| `include/libtorrent/bloom_filter.hpp (not in kademlia/)` | `src/bloom_filter.rs` | WP3 | done | BEP 33 scrape |
| `include/libtorrent/kademlia/item.hpp + src/kademlia/item.cpp` | `src/item.rs` | WP3 | done | BEP 44 `Item`, signing payload, `verify_mutable_item` |
| `include/libtorrent/kademlia/ed25519.hpp + src/kademlia/ed25519.cpp` | `src/ed25519.rs` | WP3 | done | on curve25519-dalek (ed25519-dalek is a dev-dependency oracle), see ARCHITECTURE.md section 3 |
| `include/libtorrent/kademlia/dos_blocker.hpp + src/kademlia/dos_blocker.cpp` | `src/dos_blocker.rs` | WP3 | done |  |
| `include/libtorrent/kademlia/dht_state.hpp + src/kademlia/dht_state.cpp` | `src/dht_state.rs` | WP3 | done | `DhtState`, `read_dht_state`, `save_dht_state`, `extract_node_ids` |
| `include/libtorrent/kademlia/announce_flags.hpp` | `src/announce_flags.rs` | WP3 | done | tiny; shared with WP2/WP4 so it lands first |
| `include/libtorrent/kademlia/node.hpp + src/kademlia/node.cpp` | `src/node.rs` | WP4 | done | query handlers, token generation, `incoming`, `tick` |
| `include/libtorrent/kademlia/dht_tracker.hpp + src/kademlia/dht_tracker.cpp` | `src/tracker.rs` | WP4 | done | multi-node (v4/v6) owner, timers, rate limiter |
| `include/libtorrent/kademlia/dht_observer.hpp` | `src/events.rs` | WP4 | done | alerts as an `Event` stream |
| `(new) tokio UDP driver` | `src/driver.rs (feature `tokio-driver`)` | WP4 | done | not in libtorrent: asio is its driver |

## Test cases: `test/test_dht.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `ping` | `tests/dht_node.rs` | WP4 done |
| `invalid_message` | `tests/dht_node.rs` | WP4 done |
| `node_id_testing` | `tests/node_id.rs` | done |
| `get_peers_announce` | `tests/dht_node.rs` | WP4 done |
| `scrape_v4` | `tests/dht_node.rs` | WP4 done |
| `scrape_v6` | `tests/dht_node.rs` | WP4 done |
| `id_enforcement_v4` | `tests/dht_node.rs` | WP4 done |
| `id_enforcement_v6` | `tests/dht_node.rs` | WP4 done |
| `bloom_filter` | `tests/bloom_filter.rs` | WP3 done |
| `put_v4` | `tests/dht_node.rs` | WP4 done |
| `put_v6` | `tests/dht_node.rs` | WP4 done |
| `routing_table_v4` | `tests/routing_table.rs` | done |
| `routing_table_v6` | `tests/routing_table.rs` | done |
| `bootstrap_v4` | `tests/traversal.rs` | done |
| `bootstrap_v6` | `tests/traversal.rs` | done |
| `bootstrap_want_v4` | `tests/traversal.rs` | done |
| `bootstrap_want_v6` | `tests/traversal.rs` | done |
| `short_nodes_v4` | `tests/traversal.rs` | done |
| `short_nodes_v6` | `tests/traversal.rs` | done |
| `get_peers_v4` | `tests/traversal.rs` | done |
| `get_peers_v6` | `tests/traversal.rs` | done |
| `mutable_get_v4` | `tests/traversal_items.rs` | done |
| `mutable_get_salt_v4` | `tests/traversal_items.rs` | done |
| `mutable_get_v6` | `tests/traversal_items.rs` | done |
| `mutable_get_salt_v6` | `tests/traversal_items.rs` | done |
| `immutable_get` | `tests/traversal_items.rs` | done |
| `immutable_put` | `tests/traversal_items.rs` | done |
| `mutable_put` | `tests/traversal_items.rs` | done |
| `traversal_done` | `tests/traversal_items.rs` | done |
| `dht_dual_stack` | `tests/dht_node.rs` | WP4 done |
| `multi_home` | `tests/dht_node.rs` | WP4 done |
| `signing_test1` | `tests/item.rs` | WP3 done |
| `signing_test2` | `tests/item.rs` | WP3 done |
| `signing_test3` | `tests/item.rs` | WP3 done |
| `signing_oversized_salt` | `tests/item.rs` | WP3 done |
| `verify_message` | `tests/msg.rs` | done |
| `routing_table_uniform` | `tests/routing_table.rs` | done |
| `routing_table_depth` | `tests/routing_table.rs` | done |
| `routing_table_balance` | `tests/routing_table.rs` | done |
| `routing_table_extended` | `tests/routing_table.rs` | done |
| `routing_table_set_id` | `tests/routing_table.rs` | done |
| `routing_table_for_each` | `tests/routing_table.rs` | done |
| `routing_table_split_keeps_replacements` | `tests/routing_table.rs` | done |
| `node_set_id` | `tests/dht_node.rs` | WP4 done |
| `read_only_node` | `tests/dht_node.rs` | WP4 done |
| `rpc_reply_ignores_wrong_port` | `tests/rpc_manager.rs` | done |
| `rpc_short_timeout_once` | `tests/rpc_manager.rs` | done |
| `invalid_error_msg` | `tests/rpc_manager.rs` | done |
| `unsorted_traversal_results` | `tests/traversal.rs` | done |
| `rpc_invalid_error_msg` | `tests/rpc_manager.rs` | done |
| `node_id_bucket_distribution` | `tests/node_id.rs` | done |
| `node_id_min_distance_exp` | `tests/node_id.rs` | done |
| `dht_verify_node_address` | `tests/routing_table.rs` | done |
| `dht_ip_filter` | `tests/dht_node.rs` | WP4 done |
| `dht_tracker_ip_filter` | `tests/dht_tracker.rs` | WP4 done |
| `dht_node_add_node_ip_filter` | `tests/dht_node.rs` | WP4 done |
| `generate_prefix_mask` | `tests/node_id.rs` | done |
| `distance_exp` | `tests/node_id.rs` | done |
| `compare_ip_cidr` | `tests/routing_table.rs` | done |
| `dht_state` | `tests/dht_state.rs` | WP3 done |
| `sample_infohashes` | `tests/traversal.rs` | done |
| `sample_infohashes_invalid_samples` | `tests/traversal.rs` | done |
| `node_entry_comparison` | `tests/node_entry.rs` | done |
| `mostly_verified_nodes` | `tests/routing_table.rs` | done |
| `classify_prefix` | `tests/routing_table.rs` | done |
| `replace_node_impl` | `tests/routing_table.rs` | done |
| `all_in_same_bucket` | `tests/routing_table.rs` | done |
| `rate_limit_non_positive` | `tests/dht_tracker.rs` | WP4 done |
| `rate_limit_int_max` | `tests/dht_tracker.rs` | WP4 done |
| `rate_limit_large_delta` | `tests/dht_tracker.rs` | WP4 done |
| `rate_limit_accrue_limit` | `tests/dht_tracker.rs` | WP4 done |
| `dht` | `-` | n/a |

## Test cases: `test/test_dht_storage.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `announce_peer` | `tests/storage.rs` | WP3 done |
| `dual_stack` | `tests/storage.rs` | WP3 done |
| `put_items` | `tests/storage.rs` | WP3 done |
| `counters` | `tests/storage.rs` | WP3 done |
| `set_custom` | `tests/storage.rs` | WP3 done |
| `default_set_custom` | `tests/storage.rs` | WP3 done |
| `peer_limit` | `tests/storage.rs` | WP3 done |
| `peer_prefix_limit` | `tests/storage.rs` | WP3 done |
| `peer_prefix_limit_full` | `tests/storage.rs` | WP3 done |
| `torrent_limit` | `tests/storage.rs` | WP3 done |
| `immutable_item_limit` | `tests/storage.rs` | WP3 done |
| `mutable_item_limit` | `tests/storage.rs` | WP3 done |
| `item_limit_zero` | `tests/storage.rs` | WP3 done (stricter 0 cap: stores 0 items vs C++'s 1) |
| `get_peers_dist` | `tests/storage.rs` | WP3 done |
| `get_peers_uniform` | `tests/storage.rs` | WP3 done |
| `update_node_ids` | `tests/storage.rs` | WP3 done |
| `infohashes_sample` | `tests/storage.rs` | WP3 done |
| `infohashes_sample_dist` | `tests/storage.rs` | WP3 done |
| `infohashes_sample_uniform` | `tests/storage.rs` | WP3 done |
| `dummy` | `-` | n/a |

## Test cases: `test/test_bloom_filter.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `bloom_filter` | `tests/bloom_filter.rs` | WP3 done |

## Test cases: `test/test_direct_dht.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `direct_dht_request` | `tests/traversal.rs` | done |

## Test cases: `test/test_dos_blocker.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `dos_blocker` | `tests/dos_blocker.rs` | WP3 done |

## Test cases: `test/test_ed25519.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `ed25519_test_vec1` | `tests/ed25519.rs` | WP3 done |
| `create_seed` | `tests/ed25519.rs` | WP3 done |
| `add_scalar` | `tests/ed25519.rs` | WP3 done |
| `key_exchange` | `tests/ed25519.rs` | WP3 done |
| `empty` | `-` | n/a |

## Test cases: `test/test_bdecode.cpp`

| TEST_CASE | Rust test file | WP / status |
|---|---|---|
| `integer` | `tests/bdecode.rs` | done |
| `construct_string` | `tests/bdecode.rs` | done |
| `construct_string_literal` | `tests/bdecode.rs` | done |
| `construct_string_view` | `tests/bdecode.rs` | done |
| `construct_integer` | `tests/bdecode.rs` | done |
| `string` | `tests/bdecode.rs` | done |
| `string_prefix1` | `tests/bdecode.rs` | done |
| `list` | `tests/bdecode.rs` | done |
| `dict` | `tests/bdecode.rs` | done |
| `dict_key_novalue` | `tests/bdecode.rs` | done |
| `dict_nonstring_key` | `tests/bdecode.rs` | done |
| `dict_null_key` | `tests/bdecode.rs` | done |
| `dict_unordered_keys` | `tests/bdecode.rs` | done |
| `dict_duplicate_key` | `tests/bdecode.rs` | done |
| `premature_e` | `tests/bdecode.rs` | done |
| `negative_length_prefix` | `tests/bdecode.rs` | done |
| `overflow_length_prefix` | `tests/bdecode.rs` | done |
| `close_overflow_length_prefix` | `tests/bdecode.rs` | done |
| `overflow_length_prefix2` | `tests/bdecode.rs` | done |
| `leading_zero_length_prefix` | `tests/bdecode.rs` | done |
| `nodigit_int` | `tests/bdecode.rs` | done |
| `minus_int` | `tests/bdecode.rs` | done |
| `interior_minus_int` | `tests/bdecode.rs` | done |
| `int_overflow` | `tests/bdecode.rs` | done |
| `int_overflow2` | `tests/bdecode.rs` | done |
| `int_truncated` | `tests/bdecode.rs` | done |
| `int_leading_zero` | `tests/bdecode.rs` | done |
| `bdecode_error` | `tests/bdecode.rs` | done |
| `64bit_int` | `tests/bdecode.rs` | done |
| `64bit_int_negative` | `tests/bdecode.rs` | done |
| `int_invalid_digit` | `tests/bdecode.rs` | done |
| `invalid_encoding` | `tests/bdecode.rs` | done |
| `depth_limit` | `tests/bdecode.rs` | done |
| `item_limit` | `tests/bdecode.rs` | done |
| `unexpected_eof` | `tests/bdecode.rs` | done |
| `unexpected_eof2` | `tests/bdecode.rs` | done |
| `expected_string` | `tests/bdecode.rs` | done |
| `unexpected_eof_dict_key` | `tests/bdecode.rs` | done |
| `unexpected_eof_dict_key2` | `tests/bdecode.rs` | done |
| `expected_string_dict_key2` | `tests/bdecode.rs` | done |
| `unexpected_eof_int` | `tests/bdecode.rs` | done |
| `unexpected_eof_int2` | `tests/bdecode.rs` | done |
| `expected_colon_dict` | `tests/bdecode.rs` | done |
| `empty_string` | `tests/bdecode.rs` | done |
| `partial_string` | `tests/bdecode.rs` | done |
| `list_ints` | `tests/bdecode.rs` | done |
| `dict_ints` | `tests/bdecode.rs` | done |
| `dict_at` | `tests/bdecode.rs` | done |
| `string_ptr` | `tests/bdecode.rs` | done |
| `exceed_buf_limit` | `tests/bdecode.rs` | done |
| `parse_int` | `tests/bdecode.rs` | done |
| `invalid_digit` | `tests/bdecode.rs` | done |
| `parse_int_overflow` | `tests/bdecode.rs` | done |
| `parse_length_overflow` | `tests/bdecode.rs` | done |
| `expected_colon_string` | `tests/bdecode.rs` | done |
| `dict_find_funs` | `tests/bdecode.rs` | done |
| `list_at_funs` | `tests/bdecode.rs` | done |
| `list_at_reverse` | `tests/bdecode.rs` | done |
| `dict_find_funs2` | `tests/bdecode.rs` | done |
| `print_entry` | `tests/bdecode.rs` | done |
| `print_entry2` | `tests/bdecode.rs` | done |
| `swap` | `-` | n/a (C++ memory management) |
| `swap_root` | `-` | n/a (C++ memory management) |
| `swap_disjoint` | `-` | n/a (C++ memory management) |
| `swap_root_disjoint` | `-` | n/a (C++ memory management) |
| `clear` | `-` | n/a (C++ memory management) |
| `copy_root` | `-` | n/a (C++ memory management) |
| `non_owning_refs` | `-` | n/a (C++ memory management) |
| `partial_parse` | `tests/bdecode.rs` | done |
| `partial_parse2` | `tests/bdecode.rs` | done |
| `partial_parse3` | `tests/bdecode.rs` | done |
| `partial_parse4` | `tests/bdecode.rs` | done |
| `partial_parse_string` | `tests/bdecode.rs` | done |
| `switch_buffer` | `-` | n/a (C++ memory management) |
| `long_string_99999999` | `tests/bdecode.rs` | done |
| `long_string_100000000` | `tests/bdecode.rs` | done |
| `data_offset` | `tests/bdecode.rs` | done |
| `string_offset` | `tests/bdecode.rs` | done |
| `dict_at_node` | `tests/bdecode.rs` | done |

All `done` rows for `test_bdecode.cpp` and the node-ID/`verify_message` rows of `test_dht.cpp` are ported under snake_case names prefixed `test_`; `test/dht_server.*` (a scripted DHT server used by `test_dht.cpp`/session tests) is replaced by `testing::MockSocket` plus the simulation harness WP4 builds for `tests/sim_dht.rs`.


## Simulation tests (`simulation/`)

libtorrent drives these through `libsimulator`. Here they are deterministic multi-node tests over an in-memory network built from `ManualClock`, `TestRng` and a `Transport` that routes datagrams between `Node`s (WP4: `tests/sim_dht.rs`, helper in `tests/common/`).

| file | test | Rust | WP |
|---|---|---|---|
| `simulation/test_dht.cpp` | `dht_bootstrap` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht.cpp` | `dht_dual_stack_get_peers` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht.cpp` | `dht_dual_stack_immutable_item` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht.cpp` | `dht_dual_stack_mutable_item` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht_rate_limit.cpp` | `dht_rate_limit` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht_rate_limit.cpp` | `dht_delete_socket` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht_bootstrap.cpp` | `dht_bootstrap` | `tests/sim_dht.rs` | WP4 done |
| `simulation/test_dht_storage.cpp` | `dht_storage_counters` | `tests/storage.rs` | WP3 done |
| `simulation/test_dht_storage.cpp` | `dht_storage_infohashes_sample` | `tests/storage.rs` | WP3 done |

## Fuzzers (`fuzzers/src/`)

libtorrent ships 9 DHT/bencode/ed25519 fuzzers (`bdecode_entry.cpp`, `bdecode_node.cpp`, `dht_node.cpp`, `dht_node_responses.cpp`, `dht_get_peers_reply.cpp`, `dht_get_item_reply.cpp`, `dht_sample_infohashes_reply.cpp`, `dht_put_item_request.cpp`, `ed25519.cpp`). All 9 are ported in `fuzz/fuzz_targets/`: `bdecode`, `message_parse`, `node_incoming`, `traversal_replies`, `item_verify`, `put_item_request`, `ed25519`, and `dht_ops`, plus 3 extra Rust fuzz targets (`routing_table_ops`, `state_load`, `storage_ops`). See [PARITY.md](PARITY.md) for the exact mapping.



## libtorrent divergences in the routing table

| libtorrent | behaviour | here | test |
|---|---|---|---|
| `src/kademlia/routing_table.cpp` `find_node` | after the target's bucket it takes the buckets closer to us in table order and stops at the first that fills the result. Those buckets are one distance band from the target, so a later one can hold a nearer node: 0.25-1.4% of targets near our ID miss one of the 8 closest | **fixed**: the buckets are visited in distance order (bucket `j` comes before the deeper ones when the target differs from our ID at bit `j`, after them when not), so the result is exactly the closest eligible live nodes | `routing_table::test_find_node_returns_the_closest_nodes_of_the_table`, `test_find_node_underfilled_last_bucket_goes_on_to_farther_ones`, `test_find_node_spills_into_neighbouring_buckets` |

## libtorrent divergences and quirks found by WP2 (rpc manager, traversals)

| # | libtorrent | behaviour | here | test |
|---|---|---|---|---|
| 1 | `src/kademlia/traversal_algorithm.cpp:348` (`failed`, synced to `fe14437e8`) | previously an observer outside a result list never recorded its short timeout; libtorrent `fe14437e8` also stopped penalizing the routing table on 1 s short timeouts | **aligned with `fe14437e8`**: `SHORT_TIMEOUT` is recorded unconditionally, short timeouts open a branch-factor slot without calling `node_failed`, and only the full 15 s timeout marks the node failed | `test_detached_short_timeout_is_reported_once`, `test_short_timeout_opens_a_slot_and_late_reply_restores_it` |
| 2 | `src/kademlia/get_peers.cpp:187,201` (`obfuscated_get_peers::invoke`) | the comment promises "shared prefix + 3" bits of the real info-hash, but `160 - distance_exp()` is `clz + 1`, so 4 bits past the shared prefix are revealed | **fixed**: shared prefix (`clz`) + 3, a privacy fix other nodes cannot tell apart from a random ID | `test_obfuscate_reveals_exactly_shared_prefix_plus_three_bits` |
| 3 | `traversal_algorithm::status` over `m_running_requests` | a finished lookup stays listed (with an empty list) while requests that refer to it are in flight | kept, documented on `Traversals::status` | `test_bootstrap_pings_candidates_it_did_not_reach` |
| 4 | `get_peers_observer::reply` | peers in a response that arrives after the lookup finished are still reported | kept (useful), documented | `test_late_response_still_reports_peers` |
| 5 | `src/kademlia/traversal_algorithm.cpp` (`add_entry` trimming to 100 results, `observer::done`) | a reply whose nodes push its own sender off the result list marks that request done and gives its slot back; `done` then returns early, and if it was the last request in flight the lookup never continues or ends | **fixed**: `observer_done` continues the lookup when nothing is in flight | `tracker_surface::test_lookup_ends_when_a_reply_evicts_its_own_sender` |
| 6 | `src/kademlia/traversal_algorithm.cpp` (`add_router_entries`) | a router that is also a seed is listed twice, under two placeholder IDs, so with fewer than three candidates it is asked twice | kept on purpose: in a small network it is the second answer that names the other nodes. Asking once left three nodes that joined through one router without each other for good (8 of 8 runs, 25 s) | `driver::test_driver_state_and_direct_request` |
| 7 | `src/kademlia/find_data.cpp` (`got_write_token`) | nodes claiming the same ID share the last token stored for it | **fixed**: match announce and put tokens by endpoint | `test_announce_shared_id_keeps_each_token`, `test_put_shared_id_skips_tokenless_node` |
| 8 | `traversal_algorithm::add_requests` | each reply can name a closer node even when the 100-candidate list is full | Each traversal sends at most 1,000 requests, then waits for outstanding replies or timeouts. Each private lookup phase has its own limit. Announces and puts still use the closest responders with tokens. | `test_lookup_request_limit`, `test_announce_request_limit` |
| 9 | `rpc_manager::tick` | scheduling from full timeouts alone can delay the 1 s short timeout until nearly 2 s | Schedule the earliest pending short or full timeout, with 200 ms to 1 s between ticks. | `test_tick_reports_short_then_full_timeout`, `test_tick_minimum_before_short_timeout`, `test_silent_router_opens_a_slot_on_time` |


## libtorrent divergences and quirks found by WP4 (node, tracker)

| # | libtorrent | behaviour | here | test |
|---|---|---|---|---|
| 1 | `src/kademlia/node.cpp` (`node::incoming_request`, `put` branch, synced to `2c6c4c73e`) | previously a `put` with `k` but no `seq`/`sig` or malformed optional mutable fields was stored under the mutable target or ignored | **aligned with `2c6c4c73e`**: `KeyFlags::REJECT_INVALID` rejects malformed optional `seq`/`k`/`sig`/`cas`/`salt` fields, and any partial `(k, seq, sig)` subset is rejected as `203 "incomplete mutable put"` | `put_errors::test_put_with_key_but_no_signature_is_rejected`, `put_errors::test_put_rejects_partial_and_malformed_mutable_fields` |
| 2 | `src/kademlia/node.cpp` `incoming_error` after the response was filled | an error reply still carries `r: {id, p}` and any partial results | **changed**: an error carries only `y`, `t`, `ip` and `e` (smaller, so less amplification) | `test_invalid_message` |
| 3 | `src/kademlia/dht_tracker.cpp` `state()` | every node's endpoints go into `dht_state::nodes`, v6 included; the serialiser splits them again | endpoints are split by family when the state is built | `driver::test_driver_state_and_direct_request` |
| 4 | `src/kademlia/dht_tracker.cpp` `get_mutable_item_callback` | the final authoritative callback passes the *last node's* item, which may be empty although another stack found one | the authoritative event carries the best item found across nodes | `sim_dht::test_sim_dht_dual_stack_mutable_item` |
| 5 | `dht_tracker::has_quota` with `m_last_tick` set in the constructor | n/a | the quota clock starts at the first query (the tracker is built without a time) | `test_quota_unstarted_begins_with_one_second`, `test_sim_dht_rate_limit` |
| 6 | `src/kademlia/dht_tracker.cpp` `incoming_packet` (synced to `93b47cd9e`) | `LT` client tag with major, minor, and patch nibbles | `SendQuota` and `Transport` are constructed per call; outgoing messages carry the `FW` client tag encoded from `CARGO_PKG_VERSION_{MAJOR,MINOR,PATCH}` with the patch nibble saturated at 15 | `test_client_version_encoding_saturates_patch_at_15` |
| 7 | `src/kademlia/dht_tracker.cpp` `get_immutable_item_ctx` etc.; `get_peers`, `announce`, `sample_infohashes`, `direct_request` take callbacks, `bootstrap` has none | one `std::function` per operation keeps results apart; lookups have no completion signal (libtorrent users infer it) | **extended**: every operation (BEP 44, peer lookups, announce, bootstrap, sample, direct request) returns an `OpId`; results are `Event::Operation { op, .. }` and it ends exactly once with `Event::OperationDone`, or `Event::OperationCancelled` on shutdown or socket removal. After a socket removal the lookups left on the other nodes keep sending but no longer report items, put results or samples, which name only a target or endpoint and would be taken for a later operation's; a put reports the target it was started for, whatever its data callback left. Completion of a lookup means it left the node's traversal arena (finished, last request answered or timed out). Routing: gets of one kind and target coalesce (an immutable and a mutable get of one target never share results), puts of one target and samples of one endpoint run in order, peers are delivered once per operation to every operation waiting for that info-hash, direct requests use the operation id as token. All queues are bounded (`tracker::ops::MAX_QUEUED_PUTS_PER_SLOT` 64, `MAX_QUEUED_SAMPLES_PER_ENDPOINT` 16, `MAX_OPERATIONS_PER_TARGET` 64, `MAX_OPERATIONS_IN_FLIGHT` 4096); an operation that does not fit ends at once with `Event::OperationRejected { reason: QueueFull }` (`OpError::QueueFull` through `DhtHandle`) | `test_sim_dht_concurrent_same_target_operations`, `test_sim_dht_peer_operations_complete`, `test_sim_dht_direct_request_and_sample`, `test_sim_dht_bootstrap_operation_completes`, `test_sim_dht_remove_socket_cancels_operations`, `test_sim_dht_shutdown_cancels_operations`, `test_sim_dht_put_queue_is_bounded`, `test_sim_dht_sample_and_target_queues_are_bounded`, `test_sim_dht_total_operations_are_bounded`, `test_put_completes_when_the_callback_changes_the_target`, `test_cancelled_*`, `test_gets_of_two_kinds_sharing_a_target_do_not_mix` (`tests/tracker_surface.rs`), `test_driver_put_queue_overflow_is_an_error`, `test_driver_*`, fuzz `dht_ops` |

| 8 | `src/kademlia/traversal_algorithm.cpp` `add_entry` (later aligned upstream in `83ac8fdf4`) | a node listing *us* in `nodes` previously made the lookup add and query our own ID: the request went to our own address, counted against the DoS blocker, and each such request that is dropped costs a 15 s timeout (found by the `dht_ops` fuzz target: 347 queued puts needed 600 clock steps) | **aligned with `83ac8fdf4`**: `add_entry` ignores our own node ID | `test_sim_dht_lookups_never_query_ourselves`, `test_sim_dht_queued_puts_of_one_slot_all_complete_in_order`, fuzz corpus `regress-queued-puts-of-one-slot` |
| 9 | `src/kademlia/dht_tracker.cpp` `has_quota` | the 3-second burst is refilled in full after 3 s, or after `INT_MAX / limit` microseconds (an overflow guard): 0.27 s at 8 kB/s, so bursts spaced that far apart exceed the limit many times over. Each check also drops fractional bytes while advancing the clock | **fixed**: only the 3 s gap refills it. Carry billionths of a byte across checks and rate changes in 64 bits until full or disabled | `test_quota_frequent_checks_match_one_refill`, `test_quota_fraction_survives_rate_changes`, `dht_tracker::test_quota_spaced_bursts_stay_within_the_limit` |
| 10 | `src/kademlia/dht_storage.cpp` (`aux::time_now()` in `announce_peer`, `put_*`, `refresh_infohashes_sample`) | the storage and the tracker read one global clock | there is none: the tracker hands the storage its caller's `now` through `DhtStorage::set_time` (no-op by default) before a node uses it. `DefaultStorage::with_system` follows it; `DefaultStorage::new` keeps reading its own clock | `tracker_surface::test_stored_peer_expires_on_the_callers_time`, `test_stored_item_expires_on_the_callers_time`, `test_sample_cache_refreshes_on_the_callers_time`, `storage::test_set_time_does_not_override_an_explicit_clock` |
| 11 | `src/udp_socket.cpp` `open`, `src/session_impl.cpp` `setup_listener` | an error setting `v6_only` on an IPv6 socket is ignored, which can leave a dual-stack socket | the driver's IPv6 sockets are always IPv6-only too, but the error fails `DhtHandle::bind` | `driver::test_driver_ipv6_socket_is_ipv6_only`, `driver::test_driver_wildcards_of_both_families_share_a_port` |
| 12 | `src/kademlia/node.cpp` `write_nodes_entries` | each repeated BEP 32 `want` entry repeats the table search and overwrites the same reply key | search and pack nodes once per requested family, with the same reply | `dht_node::test_repeated_want_is_answered_once` |
| 13 | `src/kademlia/dht_tracker.cpp` `add_router_node` | only existing nodes receive routers | `Dht` keeps routers across socket removals and gives them to new nodes before bootstrap | `tracker_surface::test_router_survives_last_socket_removal`, `test_router_before_first_socket`, `test_router_on_second_socket` |

### Taken from libtorrent after the synced commit

| libtorrent | what | tests |
|---|---|---|
| [#9420](https://github.com/arvidn/libtorrent/pull/9420) (`RC_2_0`) | Compare sequence numbers only among found mutable items across sockets. Keep the requested key and salt when all sockets miss. | `test_dual_stack_get_keeps_the_found_item`, `test_dual_stack_get_keeps_the_key_and_salt` |
| [#9504](https://github.com/arvidn/libtorrent/pull/9504) (`RC_2_0`) | clamp the lookup branch factor to `1..=127` while preserving saved settings. The separate in-flight cap is unnecessary with `i32` counters and a 100-entry result list. | `test_nonpositive_search_branching`, `test_search_branching_upper_bound`, `test_settings_roundtrip` |
| `524e81491`, `44be46ba0`, `e11d3df40` (master, [#9470](https://github.com/arvidn/libtorrent/pull/9470), Arvid Norberg, BSD-3-Clause) | restrict node and peer referrals in both directions, including scrape filters (ANT-2026-6KX0BF0V) | `global_addresses`, `valid_referrals`, `referral_scope_in_replies`, `referral_scope_in_find_node`, `referral_scope_in_storage` |
| `3649dd362` (master, #9455) | protect verified responders from unverified newcomers in live buckets and replacement caches when `prefer_verified_node_ids` is on | `unverified_node_keeps_verified_responders`, `unverified_node_is_cached_without_splitting`, `unverified_node_is_refused_by_full_verified_cache` |
| `385095c5c` (#9498) | nodes that claim port 0 get no place in the routing table or in a lookup | `test_routing_table_ignores_port_zero`, `test_traversal_ignores_port_zero` |
| `0e54f4133` (#9410) | skip puts when the bencoded value exceeds 1000 bytes or the salt exceeds 64 bytes | `test_put_sends_no_oversized_item`, `test_driver_refuses_an_oversized_immutable_put` |

### Peer ports

We extend the node rule to peers because port 0 cannot be contacted.
After applying `implied_port`, we reject an `announce_peer` on port 0 with
error 203 (`invalid port`) before emitting an event or storing the peer.
We skip peers on port 0 in both packed and list `get_peers` replies.

### Voting on the external address

libtorrent's session votes on the address remote nodes report (`src/ip_voter.cpp`) and calls
`dht_tracker::update_node_id`. Here `src/ip_voter.rs` does it, for the tokio driver and for any other
owner of a `Dht`. It is not a port. The differences, all deliberate:

| libtorrent | here |
|---|---|
| the first address anyone reports is adopted at once | 3 networks and two thirds of the votes; to replace one, 5 networks, two thirds and 10 minutes since the last change |
| every message with an `ip` key votes, queries and unmatched responses included, so the voter's address can be forged | only a valid response to our own request, on the socket of the node that asked, votes (`Event::ExternalAddressVote`); `Event::ExternalAddress` still reports every message |
| a voter is an IP address, and may name any number of new addresses (`m_external_address_voters` is read but never filled) | a voter is a /24 (IPv4) or /64 (IPv6) with one vote per round |
| rounds of 5 minutes or 50 votes, over a random selection of up to 40 addresses | rounds of 10 minutes or 64 votes, nothing random |
| trackers, peers and routers vote too | the DHT alone |

Tests: `tests/ip_voter.rs`, `driver::test_driver_derives_its_id_from_the_reported_address` (Linux).

### The DoS blocker and responses

libtorrent runs the DoS blocker on **every** incoming datagram in `dht_tracker::incoming_packet` (`m_blocker.incoming(ep.address(), ...)`, before the bencode parse), responses to our own requests included; this port does the same. So a peer, or several test nodes sharing one IP, that sends more than `block_ratelimit * 10` packets in the blocker's window is banned for `block_timeout` and its answers are dropped, each costing the request a 15 s timeout. Findings from the `dht_ops` investigation: the unrealistic traffic was (1) lookups querying their own node (fixed, divergence #8) and (2) the driver tests running three nodes on 127.0.0.1, which the per-IP blocker sees as one chatty peer; those tests now raise `block_ratelimit` like libtorrent's own `dht_rate_limit` simulation does. The blocker itself is unchanged.

### Test deviation: `simulation/test_dht.cpp::dht_bootstrap`

The ported `test_sim_dht_bootstrap` additionally starts a `get_peers` for a fresh random info-hash every simulated second. libtorrent's version runs a full session with a downloading torrent whose peer searches continuously exercise the DHT; with only the bootstrap and the 5-second refresh pings, 3000 nodes yield a routing table of depth 7 in 500 s (the extended table needs more than 128 verified nodes in the far half before it splits). The extra lookups stand in for the session's own searches; the assertions (depth >= 8, nodes >= 50) are libtorrent's.

