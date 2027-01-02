#include <stdint.h>
#include <stdio.h>
static int32_t hex_val(uint8_t c) {
    if (c >= '0' && c <= '9') return (int32_t)(c - '0');
    if (c >= 'a' && c <= 'f') return (int32_t)(c - 'a') + 10;
    if (c >= 'A' && c <= 'F') return (int32_t)(c - 'A') + 10;
    return -1;
}
static uint32_t decode_hex_sum(const char *s, size_t n) {
    uint32_t acc = 0u;
    for (size_t i = 0; i + 1 < n; i += 2) {
        int32_t hi = hex_val(s[i]);
        int32_t lo = hex_val(s[i + 1]);
        if (hi >= 0 && lo >= 0) acc += (uint32_t)((hi << 4) | lo);
    }
    return acc;
}
int main(void) { printf("%u\n", decode_hex_sum("0aFf10", 6)); return 0; }
