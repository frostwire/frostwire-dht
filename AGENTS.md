# `frostwire-dht` Agent & Contributor Standards

`frostwire-dht` is a sans-IO BitTorrent Mainline DHT crate ported from
libtorrent `RC_2_1` (BSD-3-Clause). It follows the FrostWire / CloudLLM-ai Rust
engineering bar.

## Required reading before making changes

- [skills/README.md](skills/README.md) — index of all engineering, concurrency,
  fuzzing, benchmarking, performance-review, and release-pipeline skills.
- [skills/rust-engineer.md](skills/rust-engineer.md) — mandatory house Rust
  coding, documentation, testing, and changelog standards.
- [docs/ENGINEERING.md](docs/ENGINEERING.md) — CI workflows, thresholds, and
  reproducible `make` targets.
- [docs/PARITY.md](docs/PARITY.md) and [docs/PORTING.md](docs/PORTING.md) —
  LibTorrent `RC_2_1` parity ledger and intentional divergences.

## Hard invariants

- **`#![forbid(unsafe_code)]`**: zero `unsafe` in crate code.
- **100% public documentation**: `#![deny(missing_docs)]` and
  `RUSTDOCFLAGS="-D warnings"` (`make doc`).
- **Tests in `tests/` only**: never put `#[cfg(test)]` modules inside `src/`.
- **100% LibTorrent `RC_2_1` parity**: `make parity-check` and
  `tests/parity_ledger.rs` must stay green (`todo == 0`, pinned upstream
  manifest, justified `n/a` rows).
- **MSRV 1.88**: `make msrv` must stay green.
- **Coverage >= 90%**: regions, functions, and lines (`make coverage`).
- **Dependency hygiene**: `make deny` clean against `deny.toml`.
- **Fuzz targets**: all targets in `fuzz/fuzz_targets/` build and replay cleanly
  (`make fuzz-build fuzz-replay`).
- **Granular commits**: one logical concern per commit; verify `make ci` before
  every commit; never push or tag without maintainer authorization.
