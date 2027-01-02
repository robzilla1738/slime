#include <stdint.h>
#include <stdio.h>
static int32_t mat_ops(void) {
    int32_t a[3][3] = { { 1, 2, 3 }, { 4, 5, 6 }, { 7, 8, 9 } };
    int32_t b[3][3] = { { 9, 8, 7 }, { 6, 5, 4 }, { 3, 2, 1 } };
    int32_t c[3][3] = { { 0 } };
    for (size_t i = 0; i < 3; i++) {
        for (size_t j = 0; j < 3; j++) {
            int32_t sum = 0;
            for (size_t k = 0; k < 3; k++) {
                sum += a[i][k] * b[k][j];
            }
            c[i][j] = sum;
        }
    }
    return c[0][0] + c[1][1] + c[2][2];
}
int main(void) { printf("%d,%d\n", mat_ops(), (int32_t)sizeof(int32_t[3][3])); return 0; }
