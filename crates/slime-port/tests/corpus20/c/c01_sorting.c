#include <stdint.h>
#include <stdio.h>
static int32_t is_sorted(const int32_t *a, size_t n) {
    for (size_t i = 1; i < n; i++) {
        if (a[i] < a[i - 1]) return 0;
    }
    return 1;
}
static int32_t insertion_sort_sum(void) {
    int32_t a[6] = { 9, 3, 7, 1, 8, 2 };
    for (size_t i = 1; i < 6; i++) {
        int32_t key = a[i];
        size_t j = i;
        while (j > 0 && a[j - 1] > key) {
            a[j] = a[j - 1];
            j--;
        }
        a[j] = key;
    }
    return is_sorted(a, 6) * 100 + a[0] * 10 + a[5];
}
int main(void) { printf("%d\n", insertion_sort_sum()); return 0; }
