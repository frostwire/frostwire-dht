# Makefile
# Sections below: build and verify, dependencies and coverage, benchmarks, soak, fuzzing.
.PHONY: build release clean fmt fmt-check check test doc help tasks clippy publish publish-dry-run ci actions-check parity parity-check msrv min-versions deny clippy-security coverage coverage-branch coverage-open bench bench-json bench-baseline bench-compare soak fuzz-build fuzz-targets fuzz-replay fuzz fuzz-cmin verify

default: help
CARGO_CMD=/usr/bin/env cargo
# cargo-sweep (cargo install cargo-sweep), when installed, deletes whatever an older build
# left in target/ that this build didn't use, so only fresh release artifacts remain.
SWEEP := $(shell command -v cargo-sweep >/dev/null 2>&1 && echo cargo sweep)
MSRV?=1.88
FUZZ_SECONDS?=60
# The crate has no `unsafe`, so AddressSanitizer would only slow the fuzzers down (about 2x); skip it.
FUZZ_FLAGS=-s none
# Coverage gate: percent required of each metric (docs/ENGINEERING.md, "Coverage").
COVERAGE_MIN?=90
# Files the gate leaves out (docs/ENGINEERING.md says why): none yet, so the pattern matches nothing.
COVERAGE_IGNORE=^$$
COVERAGE_DIR=target/coverage
# Security-relevant clippy lints on shipped code (lib and bins, not tests). SECURITY_DENY is
# clean today and gates; SECURITY_REPORT has findings and is only reported (docs/ENGINEERING.md).
SECURITY_DENY=-D clippy::unwrap_used -D clippy::todo -D clippy::unimplemented -D clippy::dbg_macro -D clippy::mem_forget
SECURITY_REPORT=-W clippy::expect_used -W clippy::panic -W clippy::indexing_slicing -W clippy::arithmetic_side_effects
# Benchmarks: where results go, the regression threshold in percent (shared CI runners are
# noisy, so it is wide; docs/ENGINEERING.md, "Benchmarks"), and extra Criterion arguments.
BENCH_DIR=target/bench
BENCH_THRESHOLD?=25
BENCH_ARGS?=
# Commit bench-baseline compares with; empty means the last successful scheduled run's.
BENCH_BASE?=
# Soak test length in seconds (at least 120; CI runs an hour weekly).
SOAK_SECONDS?=600
# Formal verification of src/kernels.rs (docs/verification.md): the pinned Anneal release, and where
# the receipt and the captured MIR/Lean artifacts go.
ANNEAL_VERSION?=0.2.0-alpha.17
ANNEAL_OUT=target/anneal

# ----------------------------------------------------------------------------------------------------------------------
# Targets
# ----------------------------------------------------------------------------------------------------------------------

# Build the crate. Does not reformat: build targets should not rewrite sources.
build: ## Build the crate in release mode, then sweep stale artifacts
	$(if $(SWEEP),$(SWEEP) --stamp)
	${CARGO_CMD} build --release
	$(if $(SWEEP),$(SWEEP) --file)

release: ## Plan the release of VERSION on every channel; GO=1 does the steps that are left
	@test -n "$(VERSION)" || (echo "usage: make release VERSION=0.3.0 [GO=1]"; exit 2)
	python3 scripts/release.py --version $(VERSION) $(if $(GO),--go) $(if $(CARD),--card)

# What CI runs: verifies formatting instead of rewriting it
ci: actions-check fmt-check check clippy test doc parity-check ## Verification-only pipeline (no source rewrites)

actions-check: ## Check third-party GitHub Actions pins
	ruby scripts/check_actions.rb
	sh scripts/tests/check_actions.sh

# LibTorrent RC_2_1 DHT parity ledger (docs/PARITY.md, docs/parity-*.tsv, README.md).
LIBTORRENT_DIR?=../rlibtorrent/vendor/libtorrent
parity: ## Regenerate docs/PARITY.md, docs/parity-*.tsv and README.md from LIBTORRENT_DIR
	python3 scripts/gen_parity.py --libtorrent $(LIBTORRENT_DIR)

parity-check: ## Fail if parity ledger or README badge/report is stale or below 100%
	python3 scripts/gen_parity.py --check --require-100

# Anneal checks the Lean proofs in verify/ against the MIR of src/kernels.rs. It runs on x86-64 Linux
# only; cargo-anneal and its pinned toolchain (rustc capture, Lean 4) install on first use.
verify: ## Formally verify src/kernels.rs with Anneal (x86-64 Linux; docs/verification.md)
	@if [ "$$(uname -s)-$$(uname -m)" != "Linux-x86_64" ]; then \
		echo "make verify: Anneal $(ANNEAL_VERSION) runs on x86-64 Linux only (CI runs verify.yml); see docs/verification.md"; \
		exit 2; fi
	@${CARGO_CMD} anneal --version 2>/dev/null | grep -qF "$(ANNEAL_VERSION)" || \
		${CARGO_CMD} install --locked cargo-anneal@$(ANNEAL_VERSION)
	${CARGO_CMD} anneal setup --clear-old </dev/null
	mkdir -p $(ANNEAL_OUT)
	${CARGO_CMD} anneal verify --request verify/request.json --receipt-out $(ANNEAL_OUT)/receipt.json \
		--artifacts $(ANNEAL_OUT)/artifacts --overwrite-artifacts

# Check the rust-version claim in Cargo.toml (needs rustup and the toolchain)
msrv: ## Type-check on the minimum supported Rust version (MSRV, default 1.88)
	${CARGO_CMD} +$(MSRV) check --release --all-targets --all-features --locked

# Dependency policy from deny.toml: advisories, licenses, bans, sources (cargo install cargo-deny).
# fuzz/ is a separate workspace (libfuzzer-sys is NCSA-licensed and links the crate by path),
# so it is checked for advisories, sources and lockfile freshness without loosening deny.toml.
deny: ## Check dependencies against deny.toml (advisories, licenses, bans, sources)
	cargo deny --locked check
	cargo deny --manifest-path fuzz/Cargo.toml --locked check advisories sources

min-versions: ## Build with the lowest dependency versions Cargo.toml accepts and check them for advisories (needs nightly)
	./scripts/min_versions.sh

# RUSTFLAGS is cleared so CI's `-D warnings` does not turn the report lints into errors.
clippy-security: ## Gate on unwrap/todo/dbg lints in shipped code; report panics, indexing, arithmetic
	RUSTFLAGS= ${CARGO_CMD} clippy --release --lib --all-features --locked -- $(SECURITY_DENY)
	mkdir -p target
	RUSTFLAGS= ${CARGO_CMD} clippy --release --lib --all-features --locked --message-format=json -- $(SECURITY_REPORT) > target/clippy-report.json
	python3 scripts/clippy_report.py target/clippy-report.json --markdown target/clippy-report.md

# Tests under instrumentation once, then three reports from the same profile data (needs
# cargo install cargo-llvm-cov and `rustup component add llvm-tools-preview`).
coverage: ## Coverage with HTML + lcov reports, failing under COVERAGE_MIN% (regions, functions, lines)
	mkdir -p $(COVERAGE_DIR)
	cargo llvm-cov clean --workspace
	cargo llvm-cov --no-report --all-features --locked
	cargo llvm-cov report --ignore-filename-regex '$(COVERAGE_IGNORE)' --html --output-dir $(COVERAGE_DIR)
	cargo llvm-cov report --ignore-filename-regex '$(COVERAGE_IGNORE)' --lcov --output-path $(COVERAGE_DIR)/lcov.info
	cargo llvm-cov report --ignore-filename-regex '$(COVERAGE_IGNORE)' --json --summary-only --output-path $(COVERAGE_DIR)/summary.json
	python3 scripts/coverage_gate.py $(COVERAGE_DIR)/summary.json --min regions=$(COVERAGE_MIN) --min functions=$(COVERAGE_MIN) --min lines=$(COVERAGE_MIN) --markdown $(COVERAGE_DIR)/summary.md

# Report only: needs nightly with llvm-tools-preview; the flag is unstable (docs/ENGINEERING.md).
coverage-branch: ## Branch coverage summary on nightly (not gated)
	CARGO_TARGET_DIR=target/branch ${CARGO_CMD} +nightly llvm-cov --branch --all-features --locked --ignore-filename-regex '$(COVERAGE_IGNORE)' --summary-only

coverage-open: coverage ## Open the HTML coverage report (macOS)
	open $(COVERAGE_DIR)/html/index.html

# Criterion benches (benches/*.rs). BENCH_ARGS=--quick gives a fast, rougher pass.
bench: ## Run every Criterion bench (BENCH_ARGS=--quick for a fast pass)
	${CARGO_CMD} bench --benches --all-features --locked -- $(BENCH_ARGS)

bench-json: ## Collect the medians of the last `make bench` into target/bench/current.json
	python3 scripts/bench.py collect --out $(BENCH_DIR)/current.json

# Builds and times the baseline commit here, because times from another machine say more about its CPU
# than about our code. The baseline is BENCH_BASE, or the commit of the newest successful scheduled run
# of bench.yml on master (needs the GitHub CLI logged in).
bench-baseline: ## Time the baseline commit on this machine into target/bench/baseline/current.json
	python3 scripts/bench.py baseline --dir $(BENCH_DIR) --commit "$(BENCH_BASE)" -- $(BENCH_ARGS)

bench-compare: ## Compare current.json with the baseline; fails past BENCH_THRESHOLD% (BENCH_ADVISORY=1 never fails)
	python3 scripts/bench.py compare $(BENCH_DIR)/current.json $(BENCH_DIR)/baseline/current.json --threshold $(BENCH_THRESHOLD) --markdown $(BENCH_DIR)/compare.md $(if $(BENCH_ADVISORY),--advisory)

# A long in-memory network simulation (tests/soak.rs).
soak: ## Soak test: SOAK_SECONDS (default 600) of simulated DHT churn and BEP 44 traffic, state-bound checks
	SOAK_SECONDS=$(SOAK_SECONDS) ${CARGO_CMD} test --release --all-features --locked --test soak -- --ignored --nocapture soak_long

# Fuzzing needs nightly and cargo-fuzz (cargo install cargo-fuzz); it is not part of `make ci`.
# cargo-fuzz does not accept `--locked`, so `cargo fetch --locked` verifies fuzz/Cargo.lock and
# populates the cache before running cargo-fuzz offline.
fuzz-build: ## Build every fuzz target (needs nightly and cargo-fuzz)
	${CARGO_CMD} fetch --manifest-path fuzz/Cargo.toml --locked
	CARGO_NET_OFFLINE=true ${CARGO_CMD} +nightly fuzz build $(FUZZ_FLAGS)

fuzz-targets: ## List the fuzz targets as a JSON array (the CI matrix reads this)
	@${CARGO_CMD} +nightly fuzz list | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read().split()))'

fuzz-replay: ## Replay each committed fuzz corpus once (fast regression pass)
	${CARGO_CMD} fetch --manifest-path fuzz/Cargo.toml --locked
	for t in $$(${CARGO_CMD} +nightly fuzz list); do CARGO_NET_OFFLINE=true ${CARGO_CMD} +nightly fuzz run $(FUZZ_FLAGS) $$t fuzz/corpus/$$t -- -runs=0 || exit 1; done

fuzz-cmin: ## Minimize one target's corpus in place before committing it: make fuzz-cmin TARGET=dht_ops
	@test -n "$(TARGET)" || { echo "usage: make fuzz-cmin TARGET=<name>"; exit 1; }
	${CARGO_CMD} fetch --manifest-path fuzz/Cargo.toml --locked
	CARGO_NET_OFFLINE=true ${CARGO_CMD} +nightly fuzz cmin $(FUZZ_FLAGS) $(TARGET) fuzz/corpus/$(TARGET)

fuzz: ## Fuzz one target: make fuzz TARGET=dht_ops FUZZ_SECONDS=60
	@test -n "$(TARGET)" || { echo "usage: make fuzz TARGET=<name> [FUZZ_SECONDS=60]"; exit 1; }
	${CARGO_CMD} fetch --manifest-path fuzz/Cargo.toml --locked
	CARGO_NET_OFFLINE=true ${CARGO_CMD} +nightly fuzz run $(FUZZ_FLAGS) $(TARGET) -- -max_total_time=$(FUZZ_SECONDS)

# Format the code
fmt: ## Format the code using cargo fmt
	${CARGO_CMD} fmt

# Verify formatting without rewriting (for CI / pre-push)
fmt-check: ## Fail if anything is unformatted
	${CARGO_CMD} fmt --check

# Check for errors without building. --all-targets covers bins, tests and benches
# under both all features and the default feature set (sans-IO without tokio-driver).
check: ## Run cargo check --release to analyze the code without compiling
	${CARGO_CMD} check --release --all-targets --all-features --locked
	${CARGO_CMD} check --release --all-targets --locked

# Strict linter, fails on warnings and suggests fixes
clippy: ## Run clippy and fail on warnings
	${CARGO_CMD} clippy --release --all-targets --all-features --locked -- -D warnings

# Run tests
test: ## Run all tests using cargo test --release
	${CARGO_CMD} test --release --all-features --locked

# Generate documentation. Broken intra-doc links fail the build (all features and default).
doc: ## Generate project documentation using cargo doc --release
	RUSTDOCFLAGS="-D warnings" ${CARGO_CMD} doc --release --all-features --no-deps --locked
	RUSTDOCFLAGS="-D warnings" ${CARGO_CMD} doc --release --no-deps --locked

# Publish to crates.io
publish: ## Publish frostwire-dht to crates.io
	${CARGO_CMD} publish

# Dry-run publish to crates.io
publish-dry-run: ## Dry-run publish to crates.io
	${CARGO_CMD} publish --dry-run

# Clean build artifacts
clean: ## Remove build artifacts using cargo clean
	${CARGO_CMD} clean

# Show all available tasks
help tasks: ## Show this help message
	@echo "Available commands:"
	@grep -E '^[a-zA-Z_-]+:.*##' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "}; {printf "\033[36m%-15s\033[0m %s\n", $$1, $$2}'
