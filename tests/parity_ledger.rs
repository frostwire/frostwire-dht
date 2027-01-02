//! Integrity verifier for the LibTorrent RC_2_1 DHT parity ledger.
//!
//! Ensures the committed parity tables (`docs/parity-files.tsv`,
//! `docs/parity-tests.tsv`, `docs/parity-fuzzers.tsv`), hand-maintained status
//! tables (`scripts/parity_*_status.tsv`), `docs/PARITY.md`, and `README.md`
//! stay accurate and grounded in real files, real non-ignored Rust tests, and
//! real Cargo-fuzz targets with committed corpora.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
struct LedgerRow {
    key: String,
    status: String,
    detail: String,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_text(rel: &str) -> String {
    let path = repo_root().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn parse_committed_tsv(rel: &str) -> Vec<LedgerRow> {
    let text = read_text(rel);
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, raw) in text.lines().enumerate() {
        let lineno = idx + 1;
        let line = raw.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if lineno == 1 && line == "key\tstatus\tdetail" {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        assert!(
            parts.len() == 2 || parts.len() == 3,
            "{rel}:{lineno}: expected 2-3 tab-separated columns, got {}",
            parts.len()
        );
        let key = parts[0].trim().to_string();
        let status = parts[1].trim().to_string();
        let detail = parts.get(2).map_or("", |s| s.trim()).to_string();
        assert!(!key.is_empty(), "{rel}:{lineno}: empty key");
        assert!(
            matches!(status.as_str(), "ported" | "n/a" | "todo"),
            "{rel}:{lineno}: invalid status `{status}` for `{key}`"
        );
        assert!(
            seen.insert(key.clone()),
            "{rel}:{lineno}: duplicate key `{key}`"
        );
        rows.push(LedgerRow {
            key,
            status,
            detail,
        });
    }
    assert!(!rows.is_empty(), "{rel}: ledger must not be empty");
    rows
}

fn parse_status_tsv(rel: &str) -> BTreeMap<String, (String, String)> {
    let text = read_text(rel);
    let mut map = BTreeMap::new();
    for (idx, raw) in text.lines().enumerate() {
        let lineno = idx + 1;
        let line = raw.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        assert!(
            parts.len() == 2 || parts.len() == 3,
            "{rel}:{lineno}: expected 2-3 tab-separated columns, got {}",
            parts.len()
        );
        let key = parts[0].trim().to_string();
        let status = parts[1].trim().to_string();
        let detail = parts.get(2).map_or("", |s| s.trim()).to_string();
        assert!(
            map.insert(key.clone(), (status, detail)).is_none(),
            "{rel}:{lineno}: duplicate status key `{key}`"
        );
    }
    assert!(!map.is_empty(), "{rel}: status file must not be empty");
    map
}

fn assert_status_sync(committed: &[LedgerRow], status_rel: &str) {
    let status_map = parse_status_tsv(status_rel);
    assert_eq!(
        committed.len(),
        status_map.len(),
        "{status_rel}: row count ({}) differs from committed ledger ({})",
        status_map.len(),
        committed.len()
    );
    for row in committed {
        let (st, det) = status_map
            .get(&row.key)
            .unwrap_or_else(|| panic!("{status_rel}: missing key `{}`", row.key));
        assert_eq!(
            st, &row.status,
            "{status_rel}: status mismatch for `{}`",
            row.key
        );
        assert_eq!(
            det, &row.detail,
            "{status_rel}: detail mismatch for `{}`",
            row.key
        );
    }
}

fn targets_from_detail(detail: &str) -> Vec<&str> {
    let head = detail.split(" -- ").next().unwrap_or(detail).trim();
    head.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn rust_files(dir: &str) -> Vec<String> {
    let mut files = Vec::new();
    let root = repo_root();
    let mut stack = vec![root.join(dir)];
    while let Some(dir) = stack.pop() {
        let entries =
            fs::read_dir(&dir).unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()));
        for entry in entries {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path
                .strip_prefix(&root)
                .expect("under repo root")
                .to_string_lossy()
                .replace('\\', "/");
            files.push(rel);
        }
    }
    files
}

/// Collect `(tests/<rel>.rs, fn_name) -> is_ignored` for every `#[test]` /
/// `#[tokio::test]` in `tests/`.
fn collect_rust_tests() -> BTreeMap<(String, String), bool> {
    let mut out = BTreeMap::new();
    for rel in rust_files("tests") {
        let content = read_text(&rel);
        let mut has_test = false;
        let mut has_ignore = false;
        for raw in content.lines() {
            let s = raw.trim();
            if s.is_empty() || s.starts_with("//") {
                continue;
            }
            if s.starts_with("#[") {
                if s.contains("#[test]") || s.contains("#[tokio::test") {
                    has_test = true;
                }
                if s.contains("#[ignore") {
                    has_ignore = true;
                }
                continue;
            }
            if has_test {
                if let Some(name) = parse_fn_name(s) {
                    let entry = out.entry((rel.clone(), name.to_string())).or_insert(false);
                    *entry |= has_ignore;
                }
            }
            has_test = false;
            has_ignore = false;
        }
    }
    out
}

fn parse_fn_name(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("pub ")
        .unwrap_or(line)
        .strip_prefix("async ")
        .unwrap_or_else(|| line.strip_prefix("pub ").unwrap_or(line));
    let after_fn = rest.strip_prefix("fn ")?;
    let name = after_fn.split(['(', '<', ' ']).next()?;
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

#[test]
fn test_parity_files_ledger_targets_exist_and_no_todo() {
    let rows = parse_committed_tsv("docs/parity-files.tsv");
    assert_status_sync(&rows, "scripts/parity_files_status.tsv");

    let root = repo_root();
    let mut ported = 0usize;
    for row in &rows {
        assert_ne!(
            row.status, "todo",
            "file parity gate failed: `{}` is still todo",
            row.key
        );
        if row.status == "n/a" {
            assert!(
                !row.detail.is_empty(),
                "file parity gate failed: n/a `{}` has no justification",
                row.key
            );
            continue;
        }
        ported += 1;
        let targets = targets_from_detail(&row.detail);
        assert!(
            !targets.is_empty(),
            "file parity gate failed: ported `{}` lists no Rust files",
            row.key
        );
        for target in targets {
            assert!(
                target.starts_with("src/") && target.ends_with(".rs"),
                "file parity gate failed: `{}` target `{target}` must be under src/*.rs",
                row.key
            );
            assert!(
                root.join(target).is_file(),
                "file parity gate failed: `{}` target `{target}` does not exist",
                row.key
            );
        }
    }
    assert!(ported > 0, "file parity ledger must have ported entries");
}

#[test]
fn test_parity_tests_ledger_targets_exist_and_not_ignored() {
    let rows = parse_committed_tsv("docs/parity-tests.tsv");
    assert_status_sync(&rows, "scripts/parity_tests_status.tsv");

    let rust_tests = collect_rust_tests();
    let mut ported = 0usize;
    for row in &rows {
        assert_ne!(
            row.status, "todo",
            "test parity gate failed: `{}` is still todo",
            row.key
        );
        if row.status == "n/a" {
            assert!(
                !row.detail.is_empty(),
                "test parity gate failed: n/a `{}` has no justification",
                row.key
            );
            continue;
        }
        ported += 1;
        let targets = targets_from_detail(&row.detail);
        assert!(
            !targets.is_empty(),
            "test parity gate failed: ported `{}` lists no Rust test functions",
            row.key
        );
        for target in targets {
            let (file, func) = target.split_once("::").unwrap_or_else(|| {
                panic!(
                    "test parity gate failed: `{}` target `{target}` must be tests/<file>.rs::<fn>",
                    row.key
                )
            });
            let is_ignored = rust_tests
                .get(&(file.to_string(), func.to_string()))
                .unwrap_or_else(|| {
                    panic!(
                        "test parity gate failed: `{}` references missing Rust test `{target}`",
                        row.key
                    )
                });
            assert!(
                !*is_ignored,
                "test parity gate failed: `{}` references #[ignore]d Rust test `{target}`",
                row.key
            );
        }
    }
    assert!(ported > 0, "test parity ledger must have ported entries");
}

#[test]
fn test_parity_fuzzers_ledger_targets_and_corpora_exist() {
    let rows = parse_committed_tsv("docs/parity-fuzzers.tsv");
    assert_status_sync(&rows, "scripts/parity_fuzzers_status.tsv");

    let root = repo_root();
    let fuzz_toml = read_text("fuzz/Cargo.toml");
    let mut ported = 0usize;
    for row in &rows {
        assert_ne!(
            row.status, "todo",
            "fuzzer parity gate failed: `{}` is still todo",
            row.key
        );
        if row.status == "n/a" {
            assert!(
                !row.detail.is_empty(),
                "fuzzer parity gate failed: n/a `{}` has no justification",
                row.key
            );
            continue;
        }
        ported += 1;
        let targets = targets_from_detail(&row.detail);
        assert!(
            !targets.is_empty(),
            "fuzzer parity gate failed: ported `{}` lists no fuzz targets",
            row.key
        );
        for target in targets {
            let name = target
                .strip_prefix("fuzz/fuzz_targets/")
                .and_then(|s| s.strip_suffix(".rs"))
                .unwrap_or_else(|| {
                    panic!(
                        "fuzzer parity gate failed: `{}` target `{target}` must be fuzz/fuzz_targets/<name>.rs",
                        row.key
                    )
                });
            assert!(
                root.join(target).is_file(),
                "fuzzer parity gate failed: `{}` target `{target}` does not exist",
                row.key
            );
            let bin_path = format!("path = \"fuzz_targets/{name}.rs\"");
            assert!(
                fuzz_toml.contains(&bin_path),
                "fuzzer parity gate failed: `{target}` is not registered in fuzz/Cargo.toml"
            );
            let corpus_dir = root.join("fuzz/corpus").join(name);
            let corpus_count = fs::read_dir(&corpus_dir)
                .unwrap_or_else(|e| {
                    panic!(
                        "fuzzer parity gate failed: missing corpus {}: {e}",
                        corpus_dir.display()
                    )
                })
                .count();
            assert!(
                corpus_count > 0,
                "fuzzer parity gate failed: corpus {} is empty",
                corpus_dir.display()
            );
        }
    }
    assert!(ported > 0, "fuzzer parity ledger must have ported entries");
}

#[test]
fn test_parity_readme_and_markdown_in_sync() {
    let files = parse_committed_tsv("docs/parity-files.tsv");
    let tests = parse_committed_tsv("docs/parity-tests.tsv");
    let fuzzers = parse_committed_tsv("docs/parity-fuzzers.tsv");

    let all: Vec<&LedgerRow> = files.iter().chain(&tests).chain(&fuzzers).collect();
    let total = all.len();
    let ported = all.iter().filter(|r| r.status == "ported").count();
    let na = all.iter().filter(|r| r.status == "n/a").count();
    let todo = all.iter().filter(|r| r.status == "todo").count();
    assert_eq!(todo, 0, "parity gate requires todo == 0");

    let readme = read_text("README.md");
    assert!(
        readme.contains(
            "<!-- PARITY-BADGE:START -->[![LibTorrent DHT parity 100%](https://img.shields.io/badge/LibTorrent_DHT_parity-100%25-brightgreen)](docs/PARITY.md)<!-- PARITY-BADGE:END -->"
        ),
        "README.md is missing the 100% LibTorrent DHT parity badge"
    );
    let expected_readme_total =
        format!("| **Total** | **{ported}** | **{na}** | **0** | **100%** |");
    assert!(
        readme.contains(&expected_readme_total),
        "README.md parity report total row does not match ledger: expected `{expected_readme_total}`"
    );

    let parity_md = read_text("docs/PARITY.md");
    let expected_md_combined =
        format!("| **Combined** | **{total}** | **{ported}** | **{na}** | **0** | **100%** |");
    assert!(
        parity_md.contains(&expected_md_combined),
        "docs/PARITY.md combined summary row does not match ledger: expected `{expected_md_combined}`"
    );
}

/// The crate and parity docs name the revision pinned by the generator.
#[test]
fn docs_match_libtorrent_revision() {
    let generator = read_text("scripts/gen_parity.py");
    let rev = generator
        .lines()
        .find_map(|line| line.strip_prefix("LIBTORRENT_DEFAULT_REV = "))
        .expect("missing LIBTORRENT_DEFAULT_REV")
        .trim_matches('"');
    assert_eq!(rev.len(), 40);
    for path in [
        "README.md",
        "docs/PORTING.md",
        "docs/PARITY.md",
        "src/lib.rs",
    ] {
        assert!(read_text(path).contains(rev), "{path} is missing {rev}");
    }
}

/// Only the crate docs carry the full commit in Rust module headers.
#[test]
fn module_headers_omit_libtorrent_revision() {
    let offenders: Vec<_> = ["src", "tests"]
        .into_iter()
        .flat_map(rust_files)
        .filter(|path| path != "src/lib.rs")
        .filter(|path| {
            read_text(path)
                .lines()
                .filter(|line| line.trim_start().starts_with("//!"))
                .flat_map(|line| line.as_bytes().windows(42))
                .any(|w| {
                    matches!(w, [b'`', hash @ .., b'`'] if hash.iter().all(u8::is_ascii_hexdigit))
                })
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "full commit in {} module headers: {offenders:?}",
        offenders.len()
    );
}
