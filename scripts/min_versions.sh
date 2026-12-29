#!/bin/sh
# Builds the library with the lowest version of every direct dependency that Cargo.toml accepts, and checks those
# versions for advisories. Apps that use the crate resolve their own versions, so our Cargo.lock doesn't protect them.
# Works on a copy under target/: the real Cargo.lock stays as it is. Only the resolver needs nightly.
set -eu
cd "$(dirname "$0")/.."
copy=target/min-versions
rm -rf "$copy"
mkdir -p "$copy"
cp -R Cargo.toml README.md deny.toml src benches "$copy/"
[ ! -d examples ] || cp -R examples "$copy/"
CARGO_TARGET_DIR="$PWD/target/min-versions-build"
export CARGO_TARGET_DIR
cd "$copy"
cargo +nightly update -Z direct-minimal-versions
cargo check --lib --all-features --locked
cargo deny --locked check advisories
