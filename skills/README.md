# `frostwire-dht` Engineering Skills

Shared Rust engineering skills and release standards for `frostwire-dht`.
Agents and contributors working in this repository should read the relevant
skills before editing code or shipping changes.

| Skill | When to load |
|---|---|
| [rust-engineer.md](rust-engineer.md) | Every code, test, API, or changelog change (zero `unsafe`, 100% rustdoc, tests in `tests/`, granular commits) |
| [rust-concurrency-patterns.md](rust-concurrency-patterns.md) | Changes to the tokio UDP driver (`src/driver.rs`), async channels, tasks, or cancellation |
| [rust-fuzzing.md](rust-fuzzing.md) | Adding or updating `fuzz/fuzz_targets/`, minimizing corpora (`make fuzz-cmin`), or triaging crashes |
| [rust-criterion-benchmarking.md](rust-criterion-benchmarking.md) | Writing or comparing Criterion benchmarks in `benches/` (`make bench`, `make bench-compare`) |
| [rust-performance-reviewer.md](rust-performance-reviewer.md) | Auditing hot paths (routing table, bencode decode, storage, tracker dispatch) for allocations or regressions |
| [release-pipeline.md](release-pipeline.md) | Cutting a release, tagging, publishing to crates.io, and post-release verification |

See also [docs/ENGINEERING.md](../docs/ENGINEERING.md) for the CI workflows and
local `make` commands, and [docs/PARITY.md](../docs/PARITY.md) for the
CI-enforced LibTorrent `RC_2_1` parity ledger.
