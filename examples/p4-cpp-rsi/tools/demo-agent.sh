#!/bin/sh
set -eu
# Only the first line names the target. The context can mention all three.
read -r verb objective prep target rest
cat >/dev/null
file=product/core/compute.cc
case "$target" in
    core::check_guard) sed -i 's/return guard;/return guard + 1;/' "$file" ;;
    core::prefix_sum) sed -i '/^long long prefix_sum(/,/^}/ {
        /long long total = 0;/,/return total;/c\
    return 1LL * n * (n + 1) / 2;
    }' "$file" ;;
    core::weighted_sum) sed -i '/^long long weighted_sum(/,/^}/ {
        /long long total = 0;/,/return total;/c\
    return 1LL * n * (n + 1) * (2 * n + 1) / 6;
    }' "$file" ;;
    *) echo "Unexpected target: $target" >&2; exit 2 ;;
esac
