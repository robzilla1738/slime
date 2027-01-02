#include <stdint.h>
#include <stdio.h>
static uint32_t xorshift32(uint32_t s) {
    s ^= s << 13u;
    s ^= s >> 17u;
    s ^= s << 5u;
    return s;
}
static uint64_t splitmix64(uint64_t x) {
    x += 0x9e3779b97f4a7c15ULL;
    x = (x ^ (x >> 30u)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27u)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31u);
}
int main(void) {
    uint32_t r = xorshift32(42u);
    uint64_t q = splitmix64(1ULL);
    printf("%u,%llu\n", r, q);
    return 0;
}
