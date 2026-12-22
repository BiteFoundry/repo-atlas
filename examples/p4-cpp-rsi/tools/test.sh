#!/bin/sh
set -eu
bin=$1
result=0
check() {
    printf '%s\n' "$1" > "$TMPDIR/input"
    actual=$("$bin" "$TMPDIR/input")
    status=pass
    if [ "$actual" != "$2" ]; then
        status=fail
        result=1
    fi
    printf '{"name":"sums-%s","status":"%s"}' "$1" "$status"
}
{
    printf '{"tests":['
    check 0 '6 0 0'
    printf ','
    check 1 '6 1 1'
    printf ','
    check 3 '6 6 14'
    printf ']}\n'
} > "$2"
exit "$result"
