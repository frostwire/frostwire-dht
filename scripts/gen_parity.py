#!/usr/bin/env python3
"""Generate and verify docs/PARITY.md, the LibTorrent RC_2_1 DHT parity ledger.

Tracks three upstream scopes from libtorrent RC_2_1:
  1. Source and header files (include/libtorrent/kademlia/*.hpp, src/kademlia/*.cpp,
     plus the supporting bencode, bloom_filter, and socket_io files).
  2. Unit and simulation tests (every TORRENT_TEST in the 11 DHT, bencode,
     bloom_filter, ed25519, and DHT simulation test files).
  3. Fuzzers (every DHT, bencode, and ed25519 target in fuzzers/src/).

Status is never guessed: it is read from the three hand-maintained TSV tables
under scripts/:
  - scripts/parity_files_status.tsv
  - scripts/parity_tests_status.tsv
  - scripts/parity_fuzzers_status.tsv

Each table has tab-separated lines:
    KEY <TAB> STATUS <TAB> TARGETS_OR_REASON
where STATUS is `ported`, `n/a`, or `todo`. Missing keys default to `todo`.

Usage:
    gen_parity.py --libtorrent DIR                regenerate docs/ and README.md
    gen_parity.py --check [--require-100] [--libtorrent DIR]
                                                  verify ledger, README, and gate
    gen_parity.py --summary                       print committed ledger counts
"""

import argparse
import glob
import hashlib
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPTS_DIR = os.path.join(ROOT, "scripts")
DOCS_DIR = os.path.join(ROOT, "docs")

FILES_STATUS = os.path.join(SCRIPTS_DIR, "parity_files_status.tsv")
TESTS_STATUS = os.path.join(SCRIPTS_DIR, "parity_tests_status.tsv")
FUZZERS_STATUS = os.path.join(SCRIPTS_DIR, "parity_fuzzers_status.tsv")

FILES_OUT = os.path.join(DOCS_DIR, "parity-files.tsv")
TESTS_OUT = os.path.join(DOCS_DIR, "parity-tests.tsv")
FUZZERS_OUT = os.path.join(DOCS_DIR, "parity-fuzzers.tsv")
PARITY_MD = os.path.join(DOCS_DIR, "PARITY.md")
README_MD = os.path.join(ROOT, "README.md")

BADGE_START = "<!-- PARITY-BADGE:START -->"
BADGE_END = "<!-- PARITY-BADGE:END -->"
REPORT_START = "<!-- PARITY-REPORT:START -->"
REPORT_END = "<!-- PARITY-REPORT:END -->"

LIBTORRENT_BRANCH = "RC_2_1"
LIBTORRENT_DEFAULT_REV = "5a3b1433d5201c06b03593309858d35d9356a847"

# Pinned upstream manifest for LIBTORRENT_DEFAULT_REV so offline CI (`--check`
# without `--libtorrent`) cannot silently pass if upstream rows are deleted
# from both docs/parity-*.tsv and scripts/parity_*_status.tsv, or if ported
# rows are quietly converted to n/a. Update only when intentionally re-syncing
# against a new libtorrent revision via `--libtorrent`.
UPSTREAM_MANIFEST = {
    "files": {
        "count": 54,
        "na": 0,
        "sha256": "48088a15bcd15e01b87ea615ee18a28fc01e590e29d818c827214bd14b962e16",
    },
    "tests": {
        "count": 197,
        "na": 20,
        "sha256": "abbc28ffb41eb6cfe334b2bf0b646ad575da20a05a7ec8dedcdd67426ed39c46",
    },
    "fuzzers": {
        "count": 9,
        "na": 0,
        "sha256": "6a845dff4d7b25ae6861f5e4d5f478702ea81ca1b32d8b64d24d4499f3d8f9c8",
    },
}

SUPPORTING_FILES = [
    "include/libtorrent/aux_/bloom_filter.hpp",
    "include/libtorrent/aux_/socket_io.hpp",
    "include/libtorrent/bdecode.hpp",
    "include/libtorrent/bencode.hpp",
    "include/libtorrent/entry.hpp",
    "src/bdecode.cpp",
    "src/bloom_filter.cpp",
    "src/entry.cpp",
]

UPSTREAM_TEST_FILES = [
    "test/test_dht.cpp",
    "test/test_dht_storage.cpp",
    "test/test_bloom_filter.cpp",
    "test/test_direct_dht.cpp",
    "test/test_dos_blocker.cpp",
    "test/test_ed25519.cpp",
    "test/test_bdecode.cpp",
    "simulation/test_dht.cpp",
    "simulation/test_dht_bootstrap.cpp",
    "simulation/test_dht_rate_limit.cpp",
    "simulation/test_dht_storage.cpp",
]

FUZZER_KEYWORDS = ("dht", "bdecode", "ed25519")
VALID_STATUSES = ("ported", "n/a", "todo")
TEST_MACRO_RE = re.compile(r"TORRENT_TEST\s*\(\s*([A-Za-z0-9_]+)\s*\)")


def load_status_tsv(path):
    """Load a hand-maintained status TSV into an ordered dict, rejecting duplicates."""
    entries = {}
    errors = []
    if not os.path.isfile(path):
        return entries, [f"missing status file: {os.path.relpath(path, ROOT)}"]
    with open(path, encoding="utf-8") as fh:
        for lineno, raw in enumerate(fh, 1):
            line = raw.rstrip("\r\n")
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 2 or len(parts) > 3:
                errors.append(
                    f"{os.path.relpath(path, ROOT)}:{lineno}: expected 2-3 tab-separated columns"
                )
                continue
            key = parts[0].strip()
            status = parts[1].strip()
            detail = parts[2].strip() if len(parts) == 3 else ""
            if not key:
                errors.append(f"{os.path.relpath(path, ROOT)}:{lineno}: empty key")
                continue
            if status not in VALID_STATUSES:
                errors.append(
                    f"{os.path.relpath(path, ROOT)}:{lineno}: invalid status {status!r} for {key}"
                )
                continue
            if key in entries:
                errors.append(
                    f"{os.path.relpath(path, ROOT)}:{lineno}: duplicate key {key!r}"
                )
                continue
            entries[key] = (status, detail)
    return entries, errors


def load_committed_keys(path):
    """Read the ordered list of keys from a committed docs/parity-*.tsv file."""
    keys = []
    errors = []
    if not os.path.isfile(path):
        return keys, [f"missing committed ledger: {os.path.relpath(path, ROOT)}"]
    seen = set()
    with open(path, encoding="utf-8") as fh:
        for lineno, raw in enumerate(fh, 1):
            line = raw.rstrip("\r\n")
            if not line:
                continue
            if lineno == 1 and line.startswith("key\t"):
                continue
            parts = line.split("\t")
            if len(parts) < 2:
                errors.append(
                    f"{os.path.relpath(path, ROOT)}:{lineno}: malformed row"
                )
                continue
            key = parts[0].strip()
            if key in seen:
                errors.append(
                    f"{os.path.relpath(path, ROOT)}:{lineno}: duplicate key {key!r}"
                )
                continue
            seen.add(key)
            keys.append(key)
    if not keys:
        errors.append(f"{os.path.relpath(path, ROOT)}: ledger has zero rows")
    return keys, errors


def scan_libtorrent_files(lt_dir):
    """Discover all libtorrent RC_2_1 DHT source and header files."""
    files = set()
    for pattern in (
        os.path.join(lt_dir, "include/libtorrent/kademlia/*.hpp"),
        os.path.join(lt_dir, "src/kademlia/*.cpp"),
    ):
        for path in glob.glob(pattern):
            files.add(os.path.relpath(path, lt_dir).replace(os.sep, "/"))
    for rel in SUPPORTING_FILES:
        full = os.path.join(lt_dir, rel)
        if not os.path.isfile(full):
            raise FileNotFoundError(f"expected libtorrent file not found: {full}")
        files.add(rel)
    return sorted(files)


def scan_libtorrent_tests(lt_dir):
    """Discover every TORRENT_TEST across the 11 upstream DHT/bencode/ed25519 files."""
    keys = []
    for rel in UPSTREAM_TEST_FILES:
        full = os.path.join(lt_dir, rel)
        if not os.path.isfile(full):
            raise FileNotFoundError(f"expected libtorrent test file not found: {full}")
        with open(full, encoding="utf-8") as fh:
            text = fh.read()
        names = TEST_MACRO_RE.findall(text)
        if not names:
            raise ValueError(f"no TORRENT_TEST found in {full}")
        for name in names:
            keys.append(f"{rel}#{name}")
    return keys


def scan_libtorrent_fuzzers(lt_dir):
    """Discover every DHT, bencode, and ed25519 fuzzer in libtorrent fuzzers/src/."""
    fuzzers = []
    for path in sorted(glob.glob(os.path.join(lt_dir, "fuzzers/src/*.cpp"))):
        base = os.path.basename(path)
        if any(kw in base for kw in FUZZER_KEYWORDS):
            fuzzers.append(os.path.relpath(path, lt_dir).replace(os.sep, "/"))
    if not fuzzers:
        raise ValueError(f"no DHT/bencode/ed25519 fuzzers found under {lt_dir}/fuzzers/src")
    return fuzzers


def read_libtorrent_rev(lt_dir):
    """Read the libtorrent checkout HEAD commit SHA if available."""
    if not lt_dir:
        return LIBTORRENT_DEFAULT_REV
    try:
        out = subprocess.check_output(
            ["git", "-C", lt_dir, "rev-parse", "HEAD"],
            stderr=subprocess.DEVNULL,
            text=True,
        ).strip()
        if re.fullmatch(r"[0-9a-f]{40}", out):
            return out
    except (OSError, subprocess.CalledProcessError):
        pass
    return LIBTORRENT_DEFAULT_REV


def apply_status(keys, status_map, label):
    """Resolve every key against the status table; missing keys become todo."""
    rows = []
    errors = []
    key_set = set(keys)
    for k in keys:
        status, detail = status_map.get(k, ("todo", ""))
        if status == "n/a" and not detail:
            errors.append(f"{label}: n/a entry {k!r} is missing a justification")
        if status == "ported" and not detail:
            errors.append(f"{label}: ported entry {k!r} is missing Rust target(s)")
        rows.append((k, status, detail))
    for k in status_map:
        if k not in key_set:
            errors.append(f"{label}: stale status key {k!r} not present in upstream keys")
    return rows, errors


def count_rows(rows):
    ported = sum(1 for _, s, _ in rows if s == "ported")
    na = sum(1 for _, s, _ in rows if s == "n/a")
    todo = sum(1 for _, s, _ in rows if s == "todo")
    applicable = ported + todo
    pct = 100.0 if applicable == 0 else (100.0 * ported / applicable)
    return {
        "total": len(rows),
        "ported": ported,
        "na": na,
        "todo": todo,
        "applicable": applicable,
        "pct": pct,
    }


def format_pct(pct):
    if pct == 100.0:
        return "100%"
    if pct == 0.0:
        return "0%"
    return f"{pct:.1f}%"


def badge_color(pct, todo):
    if todo == 0 and pct == 100.0:
        return "brightgreen"
    if pct >= 90.0:
        return "yellow"
    if pct >= 75.0:
        return "orange"
    return "red"


def render_tsv(rows):
    lines = ["key\tstatus\tdetail"]
    for k, s, d in rows:
        lines.append(f"{k}\t{s}\t{d}")
    return "\n".join(lines) + "\n"


def keys_sha256(keys):
    return hashlib.sha256(("\n".join(keys) + "\n").encode("utf-8")).hexdigest()


def verify_manifest(scope, rows, failures):
    expected = UPSTREAM_MANIFEST[scope]
    keys = [k for k, _, _ in rows]
    stats = count_rows(rows)
    if len(keys) != expected["count"]:
        failures.append(
            f"{scope}: upstream key count {len(keys)} != pinned {expected['count']}"
        )
    digest = keys_sha256(keys)
    if digest != expected["sha256"]:
        failures.append(
            f"{scope}: upstream key digest {digest} != pinned {expected['sha256']} "
            f"(update UPSTREAM_MANIFEST only when re-syncing via --libtorrent)"
        )
    if stats["na"] != expected["na"]:
        failures.append(
            f"{scope}: n/a count {stats['na']} != pinned {expected['na']} "
            f"(update UPSTREAM_MANIFEST only after reviewing n/a justifications)"
        )


def render_badge(combined):
    pct_label = f"{int(combined['pct'])}%" if combined["todo"] == 0 else f"{combined['pct']:.1f}%"
    pct_url = pct_label.replace("%", "%25")
    color = badge_color(combined["pct"], combined["todo"])
    return (
        f"[![LibTorrent DHT parity {pct_label}]"
        f"(https://img.shields.io/badge/LibTorrent_DHT_parity-{pct_url}-{color})]"
        f"(docs/PARITY.md)"
    )


def render_readme_report(file_stats, test_stats, fuzzer_stats, combined, rev):
    short_rev = rev[:9]
    lines = [
        f"Tracked against libtorrent `{LIBTORRENT_BRANCH}` (`{short_rev}`) by "
        f"[`scripts/gen_parity.py`](scripts/gen_parity.py) and gated at 100% in CI "
        f"(`make parity-check` + [`tests/parity_ledger.rs`](tests/parity_ledger.rs)).",
        "",
        "| Scope | Ported | N/A (justified) | Todo | Parity |",
        "|---|---:|---:|---:|---:|",
        f"| Source & header files | {file_stats['ported']} | {file_stats['na']} | {file_stats['todo']} | {format_pct(file_stats['pct'])} |",
        f"| Unit & simulation tests (`TORRENT_TEST`) | {test_stats['ported']} | {test_stats['na']} | {test_stats['todo']} | {format_pct(test_stats['pct'])} |",
        f"| Fuzz targets (`fuzzers/src/`) | {fuzzer_stats['ported']} | {fuzzer_stats['na']} | {fuzzer_stats['todo']} | {format_pct(fuzzer_stats['pct'])} |",
        f"| **Total** | **{combined['ported']}** | **{combined['na']}** | **{combined['todo']}** | **{format_pct(combined['pct'])}** |",
        "",
        "Full row-by-row ledger: [docs/PARITY.md](docs/PARITY.md).",
    ]
    return "\n".join(lines)


def render_parity_md(file_rows, test_rows, fuzzer_rows, rev):
    fs = count_rows(file_rows)
    ts = count_rows(test_rows)
    zs = count_rows(fuzzer_rows)
    combined = count_rows(file_rows + test_rows + fuzzer_rows)

    def md_escape(s):
        return s.replace("|", "\\|")

    lines = [
        "# LibTorrent DHT Parity Ledger",
        "",
        f"Generated by `scripts/gen_parity.py` against libtorrent `{LIBTORRENT_BRANCH}` "
        f"commit `{rev}` (BSD-3-Clause). Do not edit by hand; update "
        "`scripts/parity_*_status.tsv` and re-run `make parity`.",
        "",
        "Parity percentage is `ported / (ported + todo)` with justified `n/a` items "
        "excluded. CI fails (`make parity-check` and `tests/parity_ledger.rs`) unless "
        "`todo == 0` across all scopes, every `n/a` has a non-empty justification, "
        "and every `ported` file, Rust test function, and fuzz target exists.",
        "",
        "## Summary",
        "",
        "| Scope | Total | Ported | N/A | Todo | Parity |",
        "|---|---:|---:|---:|---:|---:|",
        f"| Source & header files | {fs['total']} | {fs['ported']} | {fs['na']} | {fs['todo']} | {format_pct(fs['pct'])} |",
        f"| Unit & simulation tests | {ts['total']} | {ts['ported']} | {ts['na']} | {ts['todo']} | {format_pct(ts['pct'])} |",
        f"| Fuzz targets | {zs['total']} | {zs['ported']} | {zs['na']} | {zs['todo']} | {format_pct(zs['pct'])} |",
        f"| **Combined** | **{combined['total']}** | **{combined['ported']}** | **{combined['na']}** | **{combined['todo']}** | **{format_pct(combined['pct'])}** |",
        "",
        "## Source & Header Files",
        "",
        "| LibTorrent file | Status | Rust module(s) / Reason |",
        "|---|---|---|",
    ]
    for k, s, d in file_rows:
        lines.append(f"| `{md_escape(k)}` | `{s}` | {md_escape(d)} |")

    lines.extend(
        [
            "",
            "## Unit & Simulation Tests (`TORRENT_TEST`)",
            "",
            "| LibTorrent test | Status | Rust test(s) / Reason |",
            "|---|---|---|",
        ]
    )
    for k, s, d in test_rows:
        lines.append(f"| `{md_escape(k)}` | `{s}` | {md_escape(d)} |")

    lines.extend(
        [
            "",
            "## Fuzz Targets (`fuzzers/src/`)",
            "",
            "| LibTorrent fuzzer | Status | Rust fuzz target(s) / Reason |",
            "|---|---|---|",
        ]
    )
    for k, s, d in fuzzer_rows:
        lines.append(f"| `{md_escape(k)}` | `{s}` | {md_escape(d)} |")

    lines.extend(
        [
            "",
            "In addition to the 9 upstream fuzz targets, `frostwire-dht` ships 3 "
            "extra Rust fuzz targets (`routing_table_ops`, `state_load`, "
            "`storage_ops`) plus a deterministic in-memory soak simulation "
            "(`tests/soak.rs`).",
            "",
        ]
    )
    return "\n".join(lines)


def update_marked_section(text, start_marker, end_marker, replacement, inline=False):
    """Replace content between start_marker and end_marker."""
    s_idx = text.find(start_marker)
    e_idx = text.find(end_marker)
    if s_idx == -1 or e_idx == -1 or e_idx < s_idx:
        raise ValueError(f"missing or malformed markers {start_marker} .. {end_marker}")
    before = text[: s_idx + len(start_marker)]
    after = text[e_idx:]
    if inline:
        return f"{before}{replacement}{after}"
    return f"{before}\n{replacement}\n{after}"


def build_readme(current_readme, file_rows, test_rows, fuzzer_rows, rev):
    fs = count_rows(file_rows)
    ts = count_rows(test_rows)
    zs = count_rows(fuzzer_rows)
    combined = count_rows(file_rows + test_rows + fuzzer_rows)
    badge = render_badge(combined)
    report = render_readme_report(fs, ts, zs, combined, rev)
    out = update_marked_section(current_readme, BADGE_START, BADGE_END, badge, inline=True)
    out = update_marked_section(out, REPORT_START, REPORT_END, report, inline=False)
    return out


def compute_all(lt_dir):
    """Compute rows from either a live libtorrent checkout or committed keys."""
    errors = []
    file_status, e = load_status_tsv(FILES_STATUS)
    errors.extend(e)
    test_status, e = load_status_tsv(TESTS_STATUS)
    errors.extend(e)
    fuzzer_status, e = load_status_tsv(FUZZERS_STATUS)
    errors.extend(e)

    if lt_dir:
        file_keys = scan_libtorrent_files(lt_dir)
        test_keys = scan_libtorrent_tests(lt_dir)
        fuzzer_keys = scan_libtorrent_fuzzers(lt_dir)
        rev = read_libtorrent_rev(lt_dir)
    else:
        file_keys, e = load_committed_keys(FILES_OUT)
        errors.extend(e)
        test_keys, e = load_committed_keys(TESTS_OUT)
        errors.extend(e)
        fuzzer_keys, e = load_committed_keys(FUZZERS_OUT)
        errors.extend(e)
        rev = LIBTORRENT_DEFAULT_REV

    file_rows, e = apply_status(file_keys, file_status, "files")
    errors.extend(e)
    test_rows, e = apply_status(test_keys, test_status, "tests")
    errors.extend(e)
    fuzzer_rows, e = apply_status(fuzzer_keys, fuzzer_status, "fuzzers")
    errors.extend(e)

    return file_rows, test_rows, fuzzer_rows, rev, errors


def check_file_matches(path, expected, failures):
    rel = os.path.relpath(path, ROOT)
    if not os.path.isfile(path):
        failures.append(f"missing generated file: {rel}")
        return
    with open(path, encoding="utf-8") as fh:
        actual = fh.read()
    if actual != expected:
        failures.append(f"stale generated file: {rel} (re-run `make parity`)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--libtorrent",
        metavar="DIR",
        help="Path to libtorrent RC_2_1 checkout (required when regenerating)",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files, status tables, and README without writing",
    )
    parser.add_argument(
        "--require-100",
        action="store_true",
        help="With --check, fail unless todo == 0 across all scopes (100%% parity)",
    )
    parser.add_argument(
        "--summary",
        action="store_true",
        help="Print a one-line summary of the committed parity ledger",
    )
    args = parser.parse_args()

    file_rows, test_rows, fuzzer_rows, rev, errors = compute_all(args.libtorrent)
    fs = count_rows(file_rows)
    ts = count_rows(test_rows)
    zs = count_rows(fuzzer_rows)
    combined = count_rows(file_rows + test_rows + fuzzer_rows)

    if args.summary:
        print(
            f"LibTorrent DHT parity: {format_pct(combined['pct'])} "
            f"({combined['ported']}/{combined['applicable']} applicable, "
            f"{combined['na']} n/a, {combined['todo']} todo) — "
            f"files {fs['ported']}/{fs['applicable']}, "
            f"tests {ts['ported']}/{ts['applicable']} ({ts['na']} n/a), "
            f"fuzzers {zs['ported']}/{zs['applicable']}"
        )
        return 0 if not errors else 1

    with open(README_MD, encoding="utf-8") as fh:
        current_readme = fh.read()

    expected_files_tsv = render_tsv(file_rows)
    expected_tests_tsv = render_tsv(test_rows)
    expected_fuzzers_tsv = render_tsv(fuzzer_rows)
    expected_md = render_parity_md(file_rows, test_rows, fuzzer_rows, rev)
    try:
        expected_readme = build_readme(current_readme, file_rows, test_rows, fuzzer_rows, rev)
    except ValueError as exc:
        errors.append(f"README.md: {exc}")
        expected_readme = None

    if args.check:
        failures = list(errors)
        verify_manifest("files", file_rows, failures)
        verify_manifest("tests", test_rows, failures)
        verify_manifest("fuzzers", fuzzer_rows, failures)
        check_file_matches(FILES_OUT, expected_files_tsv, failures)
        check_file_matches(TESTS_OUT, expected_tests_tsv, failures)
        check_file_matches(FUZZERS_OUT, expected_fuzzers_tsv, failures)
        check_file_matches(PARITY_MD, expected_md, failures)
        if expected_readme is not None and current_readme != expected_readme:
            failures.append(
                "stale parity badge/report in README.md (re-run `make parity`)"
            )
        if args.require_100:
            if combined["ported"] == 0:
                failures.append("parity gate failed: zero ported items")
            if combined["todo"] > 0:
                failures.append(
                    f"parity gate failed: {combined['todo']} todo item(s) remaining "
                    f"(files: {fs['todo']}, tests: {ts['todo']}, fuzzers: {zs['todo']}; "
                    f"overall {format_pct(combined['pct'])})"
                )
        if failures:
            for msg in failures:
                print(f"ERROR: {msg}", file=sys.stderr)
            return 1
        print(
            f"parity ok: {format_pct(combined['pct'])} "
            f"({combined['ported']} ported, {combined['na']} n/a, {combined['todo']} todo; "
            f"files {fs['ported']}/{fs['applicable']}, "
            f"tests {ts['ported']}/{ts['applicable']}, "
            f"fuzzers {zs['ported']}/{zs['applicable']})"
        )
        return 0

    if not args.libtorrent:
        print(
            "ERROR: pass --libtorrent DIR to regenerate, or --check / --summary",
            file=sys.stderr,
        )
        return 2
    if errors:
        for msg in errors:
            print(f"ERROR: {msg}", file=sys.stderr)
        return 1

    os.makedirs(DOCS_DIR, exist_ok=True)
    with open(FILES_OUT, "w", encoding="utf-8") as fh:
        fh.write(expected_files_tsv)
    with open(TESTS_OUT, "w", encoding="utf-8") as fh:
        fh.write(expected_tests_tsv)
    with open(FUZZERS_OUT, "w", encoding="utf-8") as fh:
        fh.write(expected_fuzzers_tsv)
    with open(PARITY_MD, "w", encoding="utf-8") as fh:
        fh.write(expected_md)
    with open(README_MD, "w", encoding="utf-8") as fh:
        fh.write(expected_readme)
    print(
        f"wrote parity ledger: {format_pct(combined['pct'])} "
        f"({combined['ported']} ported, {combined['na']} n/a, {combined['todo']} todo)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
