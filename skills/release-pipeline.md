---
name: release-pipeline
description: FrostWire DHT release engineering pipeline. Gates, parity verification, benchmarks, soak testing, dual independent review, changelog, tagging, crates.io publishing from a clean worktree, and post-release verification.
triggers:
  - release frostwire-dht
  - ship frostwire-dht
  - frostwire-dht release
  - publish frostwire-dht
  - release pipeline
  - version bump
---

# `frostwire-dht` Release Pipeline

Every release runs these phases in order. Any skipped phase requires an
explicit owner exception recorded in MentisDB and in the release notes.
Evidence always comes from fresh command output, never memory. Read
`docs/ENGINEERING.md` and `skills/rust-engineer.md` before starting.

## Phase 0 — Re-anchor and scope

1. Work from `~/workspace/frostwire-dht` on `master`. Bootstrap MentisDB
   (`frostwire` chain) and check recent context.
2. Run `git status --short --branch` and `git pull --rebase`. Never stage
   unrelated files (`git add -A` is forbidden).
3. Check the currently published version on crates.io rather than trusting local
   tags:
   ```bash
   curl -s -A "frostwire-dht-release" https://crates.io/api/v1/crates/frostwire-dht
   ```
4. Review `git log <last-tag>..HEAD` against `changelog.txt` (`UNRELEASED`).
   Every user-visible commit must have a changelog entry sorted by impact:
   security/data integrity, protocol/correctness fixes, features/API,
   performance, tests/fuzzing, docs/deps.
5. Choose the semantic version bump (`0.x.y` -> minor on wire/API breaks or
   major security fixes; patch on bug/security/parity fixes).

## Phase 1 — Gates (must all pass locally)

Run `rustup update stable` first so local clippy lints match CI:

```bash
make ci                 # fmt-check, check, clippy -D warnings, test, doc -D warnings, parity-check (100%)
make msrv               # Rust 1.88 minimum supported version
make deny               # advisories, licenses, bans, sources
make clippy-security    # unwrap/todo/unimplemented/dbg/mem_forget denied + report
make coverage           # >= 90% regions, functions, and lines
make fuzz-build fuzz-replay
make publish-dry-run    # verifies packaged tarball builds cleanly
```

Confirm live upstream parity if libtorrent `RC_2_1` is checked out locally:

```bash
python3 scripts/gen_parity.py --check --require-100 --libtorrent ../rlibtorrent/vendor/libtorrent
```

## Phase 2 — Performance and soak

Run before tagging whenever routing table, RPC manager, traversals, storage, or
tracker code changed:

```bash
make bench-baseline && make bench && make bench-json && make bench-compare
SOAK_SECONDS=600 make soak
```

Any regression beyond `BENCH_THRESHOLD` (25%) blocks the release until
explained or fixed.

## Phase 3 — Dual independent review

Run two independent read-only reviews of `git diff <last-tag>..HEAD`:
1. **Security / adversarial**: bencode/message parsing, DoS blocker, BEP 42/44
   validation, token secrets, amplification/reflection vectors, `#![forbid(unsafe_code)]`,
   `deny.toml` ignores, packaging list (`cargo package --list`).
2. **Correctness / libtorrent `RC_2_1` parity & performance**: state machine
   invariants, timeout/branch-factor/eviction edge cases, hot-path allocations,
   test coverage and parity ledger integrity.

Fix all Critical, High, and Medium findings in granular commits and re-run
Phase 1 before tagging.

## Phase 4 — Version bump, tag, and publish

1. Push `master` and watch all GitHub Actions runs (`ci.yml`, `audit.yml`) to
   green:
   ```bash
   gh run list --branch master --limit 5
   gh run watch <id> --exit-status
   ```
2. Commit the release bump (`Cargo.toml`, `Cargo.lock`, `fuzz/Cargo.lock`,
   `changelog.txt` header `X.Y.Z (YYYY-MM-DD)` replacing `UNRELEASED`, and
   `README.md` if needed) as `release: vX.Y.Z`, push `master`, and wait for CI
   to go green on the exact release commit.
3. Tag and push the annotated tag:
   ```bash
   git tag -a vX.Y.Z -m "frostwire-dht vX.Y.Z" <sha>
   git push origin vX.Y.Z
   ```
4. Create the GitHub Release from the changelog section and verify it is
   published (neither draft nor prerelease):
   ```bash
   gh release create vX.Y.Z --title "frostwire-dht vX.Y.Z" --notes-file <notes> --verify-tag
   gh release view vX.Y.Z --json isDraft,isPrerelease
   ```
5. Publish to crates.io from a **clean detached worktree** of the tag (never
   `--allow-dirty`), after inspecting `cargo package --list`:
   ```bash
   git worktree add --detach /tmp/frostwire-dht-publish vX.Y.Z
   (cd /tmp/frostwire-dht-publish && cargo package --list && cargo publish --dry-run && cargo publish)
   git worktree remove --force /tmp/frostwire-dht-publish
   ```
6. Verify live publication:
   - `cargo search frostwire-dht --limit 1` reports `X.Y.Z`.
   - `https://docs.rs/frostwire-dht/X.Y.Z` builds cleanly.
   - `https://docs.frostwire.com/dht/latest/` reflects the release if hosted docs
     are updated.

## Phase 5 — Post-release audit

- Confirm `git status --short --branch` is clean.
- Append a MentisDB `Summary` checkpoint (`frostwire` chain) recording the
  release commit, tag, CI run IDs, crates.io version, coverage, and parity
  counts.
