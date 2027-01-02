#include <stdint.h>
#include <stdio.h>
static size_t rle_encoded_len(const uint8_t *data, size_t n) {
    if (n == 0) return 0;
    size_t runs = 1;
    for (size_t i = 1; i < n; i++) {
        if (data[i] != data[i - 1]) runs++;
    }
    return runs * 2;
}
int main(void) {
    uint8_t data[10] = { 1, 1, 1, 2, 2, 3, 3, 3, 3, 4 };
    printf("%zu\n", rle_encoded_len(data, 10));
    return 0;
}
