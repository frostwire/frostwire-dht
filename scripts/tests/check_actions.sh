#!/bin/sh
# Quoted keys and flow mappings must enforce the same pins as block mappings.
set -eu
checker=$PWD/scripts/check_actions.rb
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir"
mkdir -p .github/actions/setup-fuzz
file=.github/actions/setup-fuzz/action.yml
cat > "$file" <<'YAML'
runs:
  using: composite
  steps:
    - "uses": vendor/tool@v2
    - { uses: vendor/tool@v2 }
    - uses: vendor/tool@abcdef0 # v2.0.0
    - uses: vendor/tool@v2
    - { name: Pinned, uses: vendor/tool@0123456789012345678901234567890123456789 } # v2.0.0
    - run: 'echo "{ uses: vendor/tool@v2 }"'
YAML
if ruby "$checker" 2>errors; then
    echo "Expected rejection of unpinned actions" >&2
    exit 1
fi
grep -F "$file:" errors | cut -d: -f2 > lines
diff -u lines - <<'EXPECTED'
4
5
6
7
EXPECTED
