#!/usr/bin/env bash
# Everything CI runs. Stops at the first failure.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --quiet
node scripts/golden.mjs --check   # viewer/engine.js against the golden files the Rust engine writes
echo "check: PASS"
