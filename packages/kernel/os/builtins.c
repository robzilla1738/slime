/* Minimal freestanding C11 builtins for the K03 RISC-V kernel. Zero heap/libc. */
#include <stddef.h>
#include <stdint.h>

void *memset(void *dst, int c, size_t n) {
    uint8_t *p = (uint8_t *)dst;
    for (size_t i = 0; i < n; ++i) p[i] = (uint8_t)c;
    return dst;
}

void *memcpy(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    for (size_t i = 0; i < n; ++i) d[i] = s[i];
    return dst;
}

int memcmp(const void *a, const void *b, size_t n) {
    const uint8_t *pa = (const uint8_t *)a;
    const uint8_t *pb = (const uint8_t *)b;
    for (size_t i = 0; i < n; ++i) {
        if (pa[i] != pb[i]) return (int)pa[i] - (int)pb[i];
    }
    return 0;
}

void __slime_trap(uint32_t code) {
    volatile uint8_t *uart = (volatile uint8_t *)0x10000000U;
    const char *msg = "\n[PANIC] slime_trap code=0x";
    while (*msg) *uart = (uint8_t)*msg++;
    static const char hex[] = "0123456789ABCDEF";
    for (int i = 28; i >= 0; i -= 4) *uart = (uint8_t)hex[(code >> i) & 0xFU];
    *uart = '\n';
    for (;;) __asm__ volatile("wfi");
}
