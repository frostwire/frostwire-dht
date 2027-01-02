# frostwire-dht

[![docs](https://docs.frostwire.com/badges/dht.svg)](https://docs.frostwire.com/dht/coverage/) <!-- PARITY-BADGE:START -->[![LibTorrent DHT parity 100%](https://img.shields.io/badge/LibTorrent_DHT_parity-100%25-brightgreen)](docs/PARITY.md)<!-- PARITY-BADGE:END -->

The BitTorrent Mainline DHT as a **sans-IO Rust library**, ported from
[libtorrent](https://github.com/arvidn/libtorrent)'s Kademlia implementation
(branch `RC_2_1`).

Target feature set (everything libtorrent RC_2_1 implements): BEP 5 (DHT),
BEP 32 (IPv6), BEP 33 (scrape, bloom filters), BEP 42 (node ID security),
BEP 43 (read-only nodes), BEP 44 (immutable and mutable items, salt, CAS),
BEP 51 (`sample_infohashes`), the routing table with replacement buckets,
RPC timeouts, traversal algorithms, the DoS blocker, rate limits, state
persistence and settings.

The node, routing table, RPC manager, traversals and storage are
deterministic state machines driven by `(datagram, endpoint, now)`, with an
injectable clock and RNG; a thin tokio UDP driver sits on top behind the
`tokio-driver` feature. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Using it

With the `tokio-driver` feature the whole DHT is one async handle:

```rust,no_run
use frostwire_dht::driver::DhtHandle;
use frostwire_dht::settings::DhtSettings;
use frostwire_dht::bencode::Entry;
use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let dht = DhtHandle::bind(&["0.0.0.0:6881".parse().unwrap()], DhtSettings::default()).await?;
    dht.bootstrap(&["router.bittorrent.com:6881", "dht.libtorrent.org:25401"]).await?;

    // BEP 5: who has this torrent?
    let ih = frostwire_dht::Sha1Hash::from_hex("08ada5a7a6183aae1e09d831df6748d566095a10").unwrap();
    let peers = dht.lookup_peers(ih, Duration::from_secs(10)).await;
    println!("{} peers", peers.len());

    // BEP 44: store and fetch an immutable item
    let (target, acks) = dht.put_immutable(Entry::from("hello")).await.unwrap();
    println!("stored under {target} on {acks} nodes: {:?}", dht.get_immutable(target).await);

    // keep the routing table across restarts
    let saved = dht.save_state().await.unwrap().encode();
    std::fs::write("dht.state", saved)?;
    Ok(())
}
```

With `DhtHandle`, `lookup_peers` returns when the lookup finishes
(its timeout is only an upper bound), `get_peers` returns a stream that ends
with the lookup, `save_state` returns `None` after shutdown, `bootstrap` maps
operation errors to `io::Error`, and `announce`, `bootstrap_endpoints`,
`sample_infohashes`, `direct_request` and the BEP 44 calls return
`Result<_, OpError>` (yielding `Err(OpError::Cancelled)` if the DHT shut down
first).

With the sans-IO `tracker::Dht`, each operation returns an `OpId` that tags
its `Event::Operation` results so concurrent operations on one target never
mix. If you drive the timers as described in [`Dht::start`], each operation
ends exactly once with `Event::OperationDone`, `Event::OperationCancelled`
(on shutdown or socket removal) or, if a queue is full, an immediate
`Event::OperationRejected`
(`OpError::QueueFull` through `DhtHandle`, whose calls return `Result<_,
OpError>`). `direct_request` refuses a request that is not a dictionary with
`OpError::InvalidRequest`.

`DhtHandle` also offers `announce`, `get_mutable`/`put_mutable` (BEP 44 with
salt and compare-and-swap through the data callback), `sample_infohashes`
(BEP 51), `direct_request`, and `events()` for a stream of everything the
node notices. To use another runtime, or none, drive `tracker::Dht` yourself:
call `add_socket` and `start(now)`, then feed it
`incoming_packet(socket, from, bytes, now)`, send what
`poll_transmit()` yields, call `poll(now)` when `next_timeout()` says so,
read `poll_event()`. `tests/sim_dht.rs` runs thousands of nodes this way in
memory, deterministically.

[`Dht::start`]: https://docs.rs/frostwire-dht/latest/frostwire_dht/tracker/struct.Dht.html#method.start

`cargo test --release --features tokio-driver --test live -- --ignored
--nocapture` checks interoperability against the real Mainline DHT.

## LibTorrent Parity

<!-- PARITY-REPORT:START -->
Tracked against libtorrent `RC_2_1` (`5a3b1433d`) by [`scripts/gen_parity.py`](scripts/gen_parity.py) and gated at 100% in CI (`make parity-check` + [`tests/parity_ledger.rs`](tests/parity_ledger.rs)).

| Scope | Ported | N/A (justified) | Todo | Parity |
|---|---:|---:|---:|---:|
| Source & header files | 54 | 0 | 0 | 100% |
| Unit & simulation tests (`TORRENT_TEST`) | 177 | 20 | 0 | 100% |
| Fuzz targets (`fuzzers/src/`) | 9 | 0 | 0 | 100% |
| **Total** | **240** | **20** | **0** | **100%** |

Full row-by-row ledger: [docs/PARITY.md](docs/PARITY.md).
<!-- PARITY-REPORT:END -->

[docs/PORTING.md](docs/PORTING.md) documents the work-package contracts, module mapping, and intentional divergences from libtorrent.

## Engineering

[![ci](https://github.com/frostwire/frostwire-dht/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/ci.yml)
[![audit](https://github.com/frostwire/frostwire-dht/actions/workflows/audit.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/audit.yml)
[![fuzz](https://github.com/frostwire/frostwire-dht/actions/workflows/fuzz.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/fuzz.yml)
[![bench](https://github.com/frostwire/frostwire-dht/actions/workflows/bench.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/bench.yml)
[![soak](https://github.com/frostwire/frostwire-dht/actions/workflows/soak.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/soak.yml)
[![security](https://github.com/frostwire/frostwire-dht/actions/workflows/security.yml/badge.svg?branch=master)](https://github.com/frostwire/frostwire-dht/actions/workflows/security.yml)
[![coverage gate](https://img.shields.io/badge/coverage%20gate-%E2%89%A590%25-brightgreen)](docs/ENGINEERING.md#coverage)

The crate follows the house standards in [skills/](skills/): `make ci`
(fmt, check, clippy `-D warnings`, tests, rustdoc `-D warnings`),
`make msrv` (Rust 1.88), `make fuzz-build` / `make fuzz-replay` / `make fuzz
TARGET=...` (nightly, cargo-fuzz). No `unsafe`. Every public item is
documented; tests live in `tests/` and port libtorrent's test cases under
snake_case names with a comment naming the original `TEST_CASE`.

CI also gates coverage (regions, functions and lines at 90%), checks the
dependencies daily against a policy, fuzzes every target weekly, runs the
benchmarks and a long in-memory churn simulation weekly, and does a weekly
security review. [docs/ENGINEERING.md](docs/ENGINEERING.md) explains each job,
its threshold and the `make` target that reproduces it.

The integer decisions the DHT makes on network input (bucket choice and
capacity, BEP 44 put/get rules, bencode integer parsing, rate-limit
thresholds) live in `src/kernels.rs` and are formally verified with
[Anneal](https://github.com/google/anneal): `make verify` (x86-64 Linux, run by
the `verify` workflow) checks a Lean proof of their exact results for every
input. [docs/verification.md](docs/verification.md) lists what is proven and
what is not.

## License and attribution

Our own code is MIT. This crate is also a derivative work of libtorrent, so the parts that
come from it stay under its license and the crate as a whole is `MIT AND BSD-3-Clause`:
keep both notices when you distribute it. libtorrent is
Copyright (c) 2003-2022 Arvid Norberg and contributors, BSD-3-Clause;
its copyright notice is retained in [LICENSE](LICENSE) next to
"Copyright (c) 2026 CloudLLM-ai contributors". See [NOTICE](NOTICE). The
C++ source is not vendored: this is a fresh Rust implementation following
the same algorithms. Each module names the libtorrent files it ports.
The [crate docs](src/lib.rs) identify the synced libtorrent `RC_2_1` commit
`5a3b1433d5201c06b03593309858d35d9356a847`.

Documentation: [docs.frostwire.com/dht](https://docs.frostwire.com/dht/latest/)
(adapted from libtorrent, BSD-3-Clause, (c) Arvid Norberg and contributors) and
[docs.rs](https://docs.rs/frostwire-dht).
