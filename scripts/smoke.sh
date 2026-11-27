#!/usr/bin/env bash
# End-to-end smoke test (Linux and Windows Git Bash): builds a temporary std-only
# git repository with 3 commits (initial + 2), a failing post-checkout hook to verify
# core.hooksPath=/dev/null, and runs build --last 2, validate, pack, and diff.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

win_path() {
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -m "$1"
  else
    printf '%s\n' "$1"
  fi
}

BIN="${REPO_ATLAS_BIN:-}"
if [ -z "$BIN" ]; then
  if [ -x "$ROOT/target/release/repo-atlas.exe" ]; then
    BIN="$ROOT/target/release/repo-atlas.exe"
  elif [ -x "$ROOT/target/release/repo-atlas" ]; then
    BIN="$ROOT/target/release/repo-atlas"
  elif [ -x "$ROOT/target/debug/repo-atlas.exe" ]; then
    BIN="$ROOT/target/debug/repo-atlas.exe"
  elif [ -x "$ROOT/target/debug/repo-atlas" ]; then
    BIN="$ROOT/target/debug/repo-atlas"
  else
    (cd "$ROOT" && cargo build -p atlas-cli)
    if [ -x "$ROOT/target/debug/repo-atlas.exe" ]; then
      BIN="$ROOT/target/debug/repo-atlas.exe"
    else
      BIN="$ROOT/target/debug/repo-atlas"
    fi
  fi
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/repo-atlas-smoke.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

REPO="$WORK/repo"
mkdir -p "$REPO"
cp "$ROOT/fixtures/extract-generic/Cargo.toml" "$REPO/Cargo.toml"
cp -R "$ROOT/fixtures/extract-generic/crates" "$REPO/crates"
printf '/target\n' > "$REPO/.gitignore"

git_repo() {
  GIT_CONFIG_GLOBAL=/dev/null \
  GIT_CONFIG_NOSYSTEM=1 \
  GIT_AUTHOR_NAME="atlas smoke" \
  GIT_AUTHOR_EMAIL="smoke@example.invalid" \
  GIT_COMMITTER_NAME="atlas smoke" \
  GIT_COMMITTER_EMAIL="smoke@example.invalid" \
  GIT_AUTHOR_DATE="2026-01-02T03:04:05Z" \
  GIT_COMMITTER_DATE="2026-01-02T03:04:05Z" \
  git -C "$REPO" -c init.defaultBranch=main -c commit.gpgsign=false -c core.autocrlf=false "$@"
}

git_repo init -q
git_repo add -A
git_repo commit -q -m "initial fixture"

# Second commit: add a helper function to shapes.rs
cat >> "$REPO/crates/gen-demo/src/shapes.rs" <<'EOF'

/// Scales an area value.
pub fn scale(v: u32) -> u32 {
    v * 2
}
EOF
git_repo add -A
git_repo commit -q -m "add scale helper"

# Third commit: call the helper from main.rs
sed 's/println!("{}", a + b + c + d + e + f as u32);/println!("{}", shapes::scale(a + b + c + d + e + f as u32));/' \
  "$REPO/crates/gen-demo/src/main.rs" > "$REPO/crates/gen-demo/src/main.rs.tmp"
mv "$REPO/crates/gen-demo/src/main.rs.tmp" "$REPO/crates/gen-demo/src/main.rs"
if ! grep -q 'shapes::scale(' "$REPO/crates/gen-demo/src/main.rs"; then
  echo "smoke: fixtures/extract-generic의 main.rs에서 바꿀 println! 줄을 못 찾음" >&2
  exit 1
fi
git_repo add -A
git_repo commit -q -m "use scale in main"

# Failing post-checkout hook: history worktrees must bypass it via core.hooksPath=/dev/null
cat > "$REPO/.git/hooks/post-checkout" <<'EOF'
#!/bin/sh
echo "smoke: post-checkout hook ran unexpectedly" >&2
exit 1
EOF
chmod +x "$REPO/.git/hooks/post-checkout"

REPO_ARG="$(win_path "$REPO")"
DATA_ARG="$(win_path "$WORK/atlas.json")"
REPORT_ARG="$(win_path "$WORK/report.json")"
HTML_ARG="$(win_path "$WORK/atlas.html")"

"$BIN" build "$REPO_ARG" --last 2 --out "$DATA_ARG" --report "$REPORT_ARG"
"$BIN" validate "$DATA_ARG"
"$BIN" pack "$DATA_ARG" --out "$HTML_ARG"
"$BIN" diff "$DATA_ARG"
"$BIN" diff "$DATA_ARG" --format json > "$WORK/diff.json"

test -s "$WORK/atlas.json"
test -s "$WORK/report.json"
test -s "$WORK/atlas.html"
test -s "$WORK/diff.json"
grep -q "<!doctype html>" "$WORK/atlas.html"

echo "smoke: PASS"
