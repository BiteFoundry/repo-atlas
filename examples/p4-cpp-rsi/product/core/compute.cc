#include "compute.h"
#include "support/math.h"
#include <stdio.h>

// Keep the repeated additions measurable even under -O2.
static long long repeat(int count, int value) {
    volatile long long sum = 0;
    for (int j = 0; j < count; ++j) sum += value;
    return sum;
}

long long check_guard() {
    long long guard = 0;
    for (int i = 1; i <= 3; ++i) guard += repeat(i, 1);
    return guard;
}

long long prefix_sum(int n) {
    if (n <= 1) return repeat(n, 1);
    long long total = 0;
    for (int i = 1; i <= n; ++i) total += repeat(i, 1);
    return total;
}

long long weighted_sum(int n) {
    if (n <= 1) return repeat(n, n);
    long long total = 0;
    for (int i = 1; i <= n; ++i) total += repeat(i, i);
    return total;
}

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    FILE *input = fopen(argv[1], "r");
    if (!input) return 2;
    int n = 0;
    int count = fscanf(input, "%d", &n);
    fclose(input);
    if (count != 1 || n < 0 || n > max_input) return 2;
    printf("%lld %lld %lld\n", check_guard(), prefix_sum(n), weighted_sum(n));
    return 0;
}
