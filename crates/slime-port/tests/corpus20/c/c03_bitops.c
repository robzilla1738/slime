#include <stdint.h>
#include <stdio.h>
static uint32_t popcount32(uint32_t x) {
    uint32_t c = 0u;
    while (x != 0u) {
        x &= x - 1u;
        c++;
    }
    return c;
}
static uint32_t rotl32(uint32_t x, uint32_t r) {
    return (x << (r & 31u)) | (x >> ((32u - r) & 31u));
}
static uint32_t next_pow2(uint32_t x) {
    if (x <= 1u) return 1u;
    x -= 1u;
    x |= x >> 1u;
    x |= x >> 2u;
    x |= x >> 4u;
    x |= x >> 8u;
    x |= x >> 16u;
    return x + 1u;
}
int main(void) {
    printf("%u,%u,%u\n", popcount32(0xF055u), rotl32(0x12345678u, 8u), next_pow2(37u));
    return 0;
}
