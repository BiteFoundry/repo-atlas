#!/usr/bin/env bash
# The desktop app (desktop/, a workspace of its own): format, lints, release build.
# Needs the webview's system packages; on Debian and Ubuntu: libwebkit2gtk-4.1-dev libxdo-dev.
set -euo pipefail
cd "$(dirname "$0")/../desktop"
cargo fmt --check
cargo clippy --locked --release --all-targets -- -D warnings
cargo build --locked --release
echo "check-desktop: PASS"
