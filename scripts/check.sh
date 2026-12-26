#!/usr/bin/env bash
# Everything CI runs. Stops at the first failing step.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

# cargo test --workspace, with the test binaries side by side instead of one after another:
# cargo builds them and hands each, with its environment and folder, to scripts/lib/test-runner.sh,
# which starts it in the background; the doc tests run in cargo meanwhile. Then every binary's
# output is shown in the order cargo started them, and a failing one fails the step.
runs=$(mktemp -d)
trap 'rm -rf "$runs"' EXIT
status=0
ATLAS_TEST_RUNS=$runs cargo test --workspace --quiet \
  --config "target.'cfg(all())'.runner = ['$root/scripts/lib/test-runner.sh']" || status=$?
started=$(find "$runs" -name 'run.??????' | wc -l)
until [ "$(find "$runs" -name 'run.??????.exit' | wc -l)" -ge "$started" ]; do sleep 0.2; done
failed=()
for r in $(ls -tr "$runs" | grep -E '^run\.[^.]+$' || true); do
  cat "$runs/$r.out"
  [ "$(cat "$runs/$r.exit")" = 0 ] || failed+=("$(sed -n 2p "$runs/$r") (폴더 $(sed -n 1p "$runs/$r"))")
done
for f in "${failed[@]}"; do echo "실패한 시험: $f" >&2; done
[ "$status" = 0 ] && [ ${#failed[@]} = 0 ] || exit 1

# viewer/dist must be what scripts/build-viewer.sh makes from the current sources. The build is the
# same bytes from the same inputs, so when the inputs and viewer/dist are those of the last check
# that passed (target/check/viewer.stamp), it is not made again; ATLAS_CHECK_VIEWER=always makes it.
viewer_inputs() {
  {
    find Cargo.toml Cargo.lock rust-toolchain.toml scripts/build-viewer.sh crates vendor viewer \
      viewer/node_modules/.package-lock.json \
      \( -path viewer/node_modules -o -path viewer/pkg -o -path viewer/dist \) -prune -o -type f -print0 2>/dev/null \
      | sort -z | xargs -0 sha256sum
    sha256sum viewer/dist/*
    rustc -vV; cargo -V; wasm-bindgen --version 2>&1 || true; node --version
    env | grep -E '^(CARGO|RUST)' | sort || true
  } | sha256sum
}
stamp=target/check/viewer.stamp
if [ "${ATLAS_CHECK_VIEWER:-}" != always ] && [ -f "$stamp" ] && [ "$(viewer_inputs)" = "$(cat "$stamp")" ]; then
  echo "viewer/dist: 입력이 지난 확인 때와 같아 다시 만들지 않음"
else
  before=$(sha256sum viewer/dist/*)
  kept=$(mktemp -d)
  cp -p viewer/dist/* "$kept/"
  ./scripts/build-viewer.sh > /dev/null
  if [ "$before" != "$(sha256sum viewer/dist/*)" ]; then
    rm -rf "$kept"
    echo "viewer/dist가 소스와 달랐음. 방금 다시 만든 viewer/dist를 커밋할 것" >&2
    exit 1
  fi
  # the same bytes: the old times back, so cargo does not build atlas-pack (which includes them) again
  for f in "$kept"/*; do touch -r "$f" "viewer/dist/$(basename "$f")"; done
  rm -rf "$kept"
  mkdir -p "$(dirname "$stamp")"
  viewer_inputs > "$stamp"
fi
node scripts/golden.mjs --check   # the viewer's engine against the golden files the Rust engine writes

echo 'oracle: checking workspace direct calls'
time (
  oracle="$root/target/check/oracle"
  mkdir -p "$oracle"
  cargo build -p atlas-cli --bin repo-atlas --target-dir "$root/target"
  export CARGO_TARGET_DIR="$oracle/cargo"
  "$root/target/debug/repo-atlas" build "$root" --overwrite --out "$oracle/atlas.json" > "$oracle/build.log" 2>&1
  awk '
    /(^|, )추출 [0-9]+([.][0-9]+)?초/ {
      sub(/^.*추출 /, ""); sub(/초.*$/, "")
      printf "oracle: self-extraction %ss (limit 60s)\n", $0
      found = 1
      if ($0 + 0 > 60) exit 1
    }
    END { if (!found) exit 1 }
  ' "$oracle/build.log"
  node scripts/oracle.mjs "$root" "$oracle/atlas.json"
  python3 -B "$root/scripts/eval_perf.py" --exe "$root/target/debug/repo-atlas" \
    --atlas "$oracle/atlas.json" --iters 30 --gate-io --gate-startup-io --out "$oracle/perf.json"
)
echo "check: PASS"
