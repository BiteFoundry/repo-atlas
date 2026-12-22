#include "compute.h"
#include "support/math.h"
#include <stdio.h>

static long long prefix(int n) {
    long long sum = 0;
    for (int j = 1; j <= n; ++j) sum += j;
    return sum;
}

long long compute(int n) {
    long long total = 0;
    for (int i = 1; i <= n; ++i) total += prefix(i);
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
    printf("%lld\n", compute(n));
    return 0;
}
