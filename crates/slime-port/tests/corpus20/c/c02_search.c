#include <stdint.h>
#include <stdio.h>
static int32_t bin_search(const int32_t *a, size_t n, int32_t target) {
    size_t lo = 0;
    size_t hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (a[mid] == target) return (int32_t)mid;
        if (a[mid] < target) lo = mid + 1;
        else hi = mid;
    }
    return -1;
}
int main(void) {
    int32_t a[7] = { 2, 5, 8, 12, 16, 23, 38 };
    printf("%d,%d,%d\n", bin_search(a, 7, 16), bin_search(a, 7, 2), bin_search(a, 7, 9));
    return 0;
}
