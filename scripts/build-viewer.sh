#!/usr/bin/env bash
# Builds viewer/dist/: the WebAssembly engine (crates/atlas-wasm) and the viewer script that wraps it.
# The results are committed, so that `cargo build` needs neither Node nor the wasm tools.
# needs: rustup target wasm32-unknown-unknown, wasm-bindgen-cli 0.2.130, Node 18+
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd)

want=0.2.130
have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)
if [ "$have" != "$want" ]; then
  echo "wasm-bindgen $want이 필요함 (있는 것: ${have:-없음}). cargo install wasm-bindgen-cli --version $want --locked" >&2
  exit 2
fi
[ -d viewer/node_modules ] || (cd viewer && npm ci --no-audit --no-fund)

# paths are taken out of the wasm so the same sources give the same bytes on any machine
export RUSTFLAGS="--remap-path-prefix=$root=/atlas --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$(rustc --print sysroot)=/rust"
cargo build --quiet --locked --profile wasm --target wasm32-unknown-unknown -p atlas-wasm
rm -rf viewer/pkg
wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir viewer/pkg --out-name atlas_wasm target/wasm32-unknown-unknown/wasm/atlas_wasm.wasm

viewer/node_modules/.bin/tsc -p viewer
mkdir -p viewer/dist
viewer/node_modules/.bin/esbuild viewer/src/global.ts --bundle --format=iife --target=es2022 --charset=utf8 \
  --legal-comments=none --log-level=warning --log-override:empty-import-meta=silent --outfile=viewer/dist/engine.js
cp viewer/pkg/atlas_wasm_bg.wasm viewer/dist/atlas.wasm
echo "viewer/dist: engine.js $(wc -c < viewer/dist/engine.js) B, atlas.wasm $(wc -c < viewer/dist/atlas.wasm) B"
