#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo test --workspace --locked --offline
cargo build --workspace --locked --offline
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cmd() {
    printf '%s\n' 'synthetic-demo-only' | "${CARGO_TARGET_DIR:-target}/debug/ledger" "$dir/fixture.db" "$@"
}
cmd add fixtures/A.xlsx
hashA=$(cmd rows | head -1|cut -d: -f1)
cmd task sample "$hashA:2" 3
cmd run sample
cmd add fixtures/B.xlsx
hashB=$(cmd preview fixtures/B.xlsx |head -1|cut -d' ' -f1)
cmd pair "$hashA:3" "$hashB:2"
cmd pair "$hashA:5" "$hashB:3"
cmd run sample > "$dir/after"
cat "$dir/after"
grep -q 'B → C  650000.00 元' "$dir/after"
cmd delete "$hashB" CONFIRM
cmd run sample > "$dir/removed"
if grep -q 'B → C' "$dir/removed"; then exit 1; fi
echo "PASS: A -> A+B -> A"
