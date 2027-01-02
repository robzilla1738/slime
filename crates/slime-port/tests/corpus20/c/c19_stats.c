#include <stdint.h>
#include <stdio.h>
static int32_t array_stats(const int32_t *a, size_t n) {
    int32_t lo = a[0];
    int32_t hi = a[0];
    int32_t sum = 0;
    for (size_t i = 0; i < n; i++) {
        if (a[i] < lo) lo = a[i];
        if (a[i] > hi) hi = a[i];
        sum += a[i];
    }
    return lo * 100 + hi * 10 + sum / (int32_t)n;
}
int main(void) {
    int32_t xs[5] = { 4, 8, 2, 10, 6 };
    printf("%d\n", array_stats(xs, 5));
    return 0;
}
