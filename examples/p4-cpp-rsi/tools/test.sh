#!/bin/sh
set -eu
status=pass
printf '3\n' > "$TMPDIR/input"
actual=$("$1" "$TMPDIR/input")
[ "$actual" = 10 ] || status=fail
printf '{"tests":[{"name":"sum-through-three","status":"%s"}]}\n' "$status" > "$2"
[ "$status" = pass ]
