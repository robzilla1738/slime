#include <stdint.h>
#include <stdio.h>
static uint32_t zigzag_encode(int32_t n) {
    uint32_t u = (uint32_t)n;
    uint32_t s = (uint32_t)(n >> 31);
    return (u << 1u) ^ s;
}
static size_t uleb128_len(uint64_t v) {
    size_t len = 1;
    while (v >= 128ULL) {
        v >>= 7u;
        len++;
    }
    return len;
}
int main(void) {
    printf("%u,%u,%zu\n", zigzag_encode(-1), zigzag_encode(42), uleb128_len(300ULL));
    return 0;
}
