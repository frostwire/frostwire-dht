# Formal verification

Part of this crate is machine-checked with [Anneal](https://github.com/google/anneal),
Google's verifier for Rust. Anneal compiles a crate with a pinned rustc, takes the
compiler's MIR (the low-level program rustc actually generates), translates it into
the Lean 4 proof assistant, and checks a Lean proof that this MIR satisfies a
specification. Lean's kernel checks the proof, which only uses Lean's three standard
axioms. Anneal writes a receipt that records the crate, the specification hash and
the result.

Anneal is an alpha. Its MIR semantics are experimental, it runs on x86-64 Linux only,
and it handles only crates without dependencies that use integers and `bool` (no
references, slices, structs or heap). So the verified code is a small dependency-free
module, `src/kernels.rs`. It holds the integer and boolean decisions that the DHT
makes on data from the network, and the production code calls it. The comment at
each call site names the property that covers it.

## What is proven

`verify/Spec.lean` is the specification. A reviewer only needs to read this file to
know what is claimed. For every function in `src/kernels.rs`, the checked claim covers
**every value of every argument** (every `u32`, `i64`, `usize`, `bool`). It says:

- **Safety (all 11 functions).** The function returns. It never panics, hits
  undefined behaviour or loops forever.
- **Exact result (9 functions).** The result equals a mathematical formula over
  unbounded integers, so silent wrap-around is ruled out as well.

| Function | Property (`verify/Spec.lean`) | What it says |
|---|---|---|
| `distance_exp_from_clz` | `distanceExpFromClz` (line 59) | `159 - clz`, `0` once `clz >= 159` |
| `bucket_index` | `bucketIndex` (line 73), `bucketIndexInBounds` (line 80) | exact bucket choice; below `n` whenever the table has `n > 0` buckets |
| `bucket_limit` | `bucketLimit` (line 88) | size times 16/8/4/2 for the first four buckets of an extended table, **saturating at `usize::MAX`** |
| `at_capacity` | `atCapacity` (line 101) | `len >= limit` as integers (negative limit, huge `len`) |
| `saturating_count` | `saturatingCount` (line 107) | `n` capped at `i32::MAX` |
| `ban_threshold` | `banThreshold` (line 113) | `10 * rate` clamped to `i32` |
| `decimal_push` | `decimalPush` (line 123) | `val * 10 + digit` when it fits in an `i64`, else `-1` (bencode integer parsing) |
| `mutable_put_verdict` | `mutablePutVerdict` (line 134) | BEP 44 put rules: CAS mismatch, sequence too low, store |
| `get_sends_value` | `getSendsValue` (line 146) | BEP 44 get rule |
| `is_local_v4`, `is_local_v6_prefix` | safety only | see "Limits" |

The claim checked is `Expected.claim`, Anneal's `CrateTheorem` for the captured crate
and `Spec.specs`. The proof is `verify/Proof.lean`.

## Bug found

The proof of `bucketLimit` did not go through against the original code.
`bucket_limit` multiplied the configured bucket size by 16 without checking for
overflow. A size above `usize::MAX / 16` wrapped in release builds and panicked in
debug builds. It now saturates. The regression test is `test_bucket_limit_saturates` in
`tests/routing_table.rs`. It failed before the fix with "attempt to multiply with
overflow".

## Running it

```
make verify
```

`make verify` installs `cargo-anneal` (pinned in the Makefile) and its toolchain, then
runs `cargo anneal verify --request verify/request.json`. It needs x86-64 Linux; on other
systems it says so and stops. CI runs it in `.github/workflows/verify.yml` on every
change to `src/kernels.rs`, `verify/`, the Makefile or that workflow. It uploads the
receipt and the captured program as the `anneal-verification` artifact. With caches,
the `make verify` step takes about 70 seconds and the job about 100 seconds.

## How the proof works and how to update it

`verify/Proof.lean` is generated. For each function, Anneal's symbolic executor turns
the MIR into a path tree: the branch conditions and the value returned on each path.
The proof then:

1. states that tree and checks it with `rfl`;
2. rewrites every branch condition and result into integer arithmetic with one `simp`
   call, using the lemmas at the top of the file (they relate Anneal's symbolic
   scalars to integers and rule out wrap-around under the path conditions);
3. closes what remains with `omega`.

Safety for all 11 functions follows from the same trees: no path ends in a failed
assertion or an unsupported operation.

After changing `src/kernels.rs`, keep the functions in the order that `config.py`
lists and regenerate:

1. Run `make verify` once on Linux (or push and download the `anneal-verification`
   artifact). Copy `capture/Captured.lean` and `generated/Expected.lean` from the
   artifacts, plus `verify/Spec.lean`, into a scratch directory.
2. `python3 verify/gen/mkprobe.py verify/gen/config.py > Probe.lean`, then compile
   Captured, Spec, Expected and Probe with Lean 4.35.0. Add the Anneal toolchain's
   `share/anneal/prebuilt/lib` to `LEAN_PATH`. The compiler's output is the trees;
   save it as `trees.txt`.
3. `python3 verify/gen/genproof.py trees.txt verify/gen/Lemmas.lean
   verify/gen/Support.lean verify/gen/config.py verify/Proof.lean`.
4. `make verify`.

For a new function, add its parameter types and property name to
`verify/gen/config.py`. Then state the property in `verify/Spec.lean`.

Rules Anneal enforces that matter when editing:

- the specification may import only `Trusted.*`;
- the proof may import bundled `Anneal.*` modules and individual `Init.*` modules, but
  not the umbrella `Init`, and not `Init.Data.List.Lemmas`, directly or through
  `Init.Data.BitVec.Lemmas`;
- `sorry` and extra axioms are rejected.

## Limits

- **The checked program is the MIR that Anneal's pinned rustc (nightly-2026-05-31)
  produces for `src/kernels.rs` in a release build** (`-Coverflow-checks=no`). The rest of the
  crate is not verified. The link between the two is the call sites, which are plain
  calls. Code review keeps them that way, along with the comments that name the
  properties.
- `is_local_v4` and `is_local_v6_prefix` are proven safe but their results are not
  specified. They are decided by bit masks (`&`, `>>`), and the integer method above
  needs a bit-vector decision procedure for them. Anneal ships one (`Anneal.BitVec`,
  `Anneal.BitTrieLrat`), but it was not wired in here. Their behaviour is covered by
  the unit tests.
- The bencode parser, KRPC messages, routing table and storage use references, slices,
  structs, `Vec` and `HashMap`. Anneal's pointer-free profile cannot express them.
  Only the arithmetic they rely on has been moved into the kernels.
- Anneal trusts its MIR semantics, its Rust-to-Lean translation, rustc and Lean
  itself; see Anneal's threat model.
