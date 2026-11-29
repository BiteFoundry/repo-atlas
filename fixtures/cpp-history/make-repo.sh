#!/usr/bin/env bash
# Makes the git repository of the C/C++ history fixture in <dir> (a new folder): one commit per
# steps/<n>, with the files of steps/<n>/files laid over the ones before and steps/<n>/MESSAGE as
# its title. Names and dates are fixed, so the commits get the same shas every time.
set -euo pipefail
# A Git shell alias launched from a linked worktree exports GIT_DIR. Fixture commands must
# discover the new repository at "$out", independent of that worktree and its index.
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
out="${1:?usage: make-repo.sh <new folder>}"
if [ -e "$out" ]; then
  echo "make-repo.sh: $out already exists" >&2
  exit 2
fi
mkdir -p "$out"
export GIT_AUTHOR_NAME=atlas GIT_AUTHOR_EMAIL=atlas@example.invalid
export GIT_COMMITTER_NAME=atlas GIT_COMMITTER_EMAIL=atlas@example.invalid
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
git -C "$out" init --quiet --initial-branch=main
n=0
for step in $(ls "$here/steps" | sort -n); do
  n=$((n + 1))
  cp -R "$here/steps/$step/files/." "$out/"
  export GIT_AUTHOR_DATE="2026-01-0${n}T12:00:00Z" GIT_COMMITTER_DATE="2026-01-0${n}T12:00:00Z"
  git -C "$out" add -A
  git -C "$out" -c commit.gpgsign=false commit --quiet -m "$(cat "$here/steps/$step/MESSAGE")"
done
git -C "$out" log --format='%h %s'
