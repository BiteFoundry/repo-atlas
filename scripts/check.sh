#!/usr/bin/env bash
# Everything CI runs. Stops at the first failure.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --quiet
# viewer/dist must be what scripts/build-viewer.sh makes from the current sources
before=$(sha256sum viewer/dist/*)
./scripts/build-viewer.sh > /dev/null
if [ "$before" != "$(sha256sum viewer/dist/*)" ]; then
  echo "viewer/dist가 소스와 달랐음. 방금 다시 만든 viewer/dist를 커밋할 것" >&2
  exit 1
fi
node scripts/golden.mjs --check   # the viewer's engine against the golden files the Rust engine writes
echo "check: PASS"
