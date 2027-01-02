#include <stdint.h>
#include <stdio.h>
#include <string.h>
static uint32_t fnv1a(const char *s) {
    uint32_t h = 2166136261u;
    size_t n = strlen(s);
    for (size_t i = 0; i < n; i++) {
        h ^= (uint32_t)s[i];
        h *= 16777619u;
    }
    return h;
}
static uint32_t adler32(const char *s) {
    uint32_t a = 1u;
    uint32_t b = 0u;
    size_t n = strlen(s);
    for (size_t i = 0; i < n; i++) {
        a = (a + (uint32_t)s[i]) % 65521u;
        b = (b + a) % 65521u;
    }
    return (b << 16u) | a;
}
int main(void) {
    printf("%08x,%08x\n", fnv1a("slime"), adler32("slime"));
    return 0;
}
