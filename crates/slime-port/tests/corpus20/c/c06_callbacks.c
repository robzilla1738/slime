#include <stdint.h>
#include <stdio.h>
typedef int32_t (*binop_t)(int32_t, int32_t);
typedef int32_t (*pred_t)(int32_t);
static int32_t add_fn(int32_t a, int32_t b) { return a + b; }
static int32_t mul_fn(int32_t a, int32_t b) { return a * b; }
static int32_t is_even(int32_t x) { return (x % 2 == 0) ? 1 : 0; }
static int32_t fold_arr(const int32_t *a, size_t n, int32_t init, binop_t op) {
    int32_t acc = init;
    for (size_t i = 0; i < n; i++) acc = op(acc, a[i]);
    return acc;
}
static int32_t count_if(const int32_t *a, size_t n, pred_t p) {
    int32_t c = 0;
    for (size_t i = 0; i < n; i++) {
        if (p(a[i])) c++;
    }
    return c;
}
int main(void) {
    int32_t a[5] = { 1, 2, 3, 4, 5 };
    printf("%d,%d,%d\n", fold_arr(a, 5, 0, add_fn), fold_arr(a, 5, 1, mul_fn), count_if(a, 5, is_even));
    return 0;
}
