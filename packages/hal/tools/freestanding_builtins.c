/* Minimal freestanding C11 compiler-rt/EABI builtins for K01 bare-metal QEMU proof.
 *
 * Provides only pure integer 64-bit division (used by Bosch BME280/BMP280 compensation
 * on 32-bit targets), byte copy/fill primitives, and a single-core TLS slot for the
 * compiler's foreground stack-depth guard. Zero heap, zero libc, zero syscalls.
 */
#include <stddef.h>
#include <stdint.h>

static uint64_t udivmod64(uint64_t num, uint64_t den, uint64_t *rem_out) {
    if (den == 0ULL) {
        if (rem_out) *rem_out = 0ULL;
        return 0ULL;
    }
    uint32_t n_lo = (uint32_t)num;
    uint32_t n_hi = (uint32_t)(num >> 32);
    uint32_t q_lo = 0U, q_hi = 0U;
    uint64_t rem = 0ULL;
    for (int i = 63; i >= 0; --i) {
        uint32_t bit = (i >= 32) ? ((n_hi >> (i - 32)) & 1U) : ((n_lo >> i) & 1U);
        uint32_t r_lo = (uint32_t)rem;
        uint32_t r_hi = (uint32_t)(rem >> 32);
        r_hi = (r_hi << 1) | (r_lo >> 31);
        r_lo = (r_lo << 1) | bit;
        rem = ((uint64_t)r_hi << 32) | (uint64_t)r_lo;
        if (rem >= den) {
            rem -= den;
            if (i >= 32) {
                q_hi |= (1U << (i - 32));
            } else {
                q_lo |= (1U << i);
            }
        }
    }
    if (rem_out) *rem_out = rem;
    return ((uint64_t)q_hi << 32) | (uint64_t)q_lo;
}

int64_t __divdi3(int64_t a, int64_t b) {
    int neg_q = (a < 0) ^ (b < 0);
    uint64_t ua = a < 0 ? (uint64_t)(-(a + 1)) + 1ULL : (uint64_t)a;
    uint64_t ub = b < 0 ? (uint64_t)(-(b + 1)) + 1ULL : (uint64_t)b;
    uint64_t q = udivmod64(ua, ub, NULL);
    return neg_q ? -(int64_t)q : (int64_t)q;
}

#if defined(__arm__)
static int64_t slime_sremdi3(int64_t a, int64_t b) {
    int neg_a = a < 0;
    uint64_t ua = neg_a ? (uint64_t)(-(a + 1)) + 1ULL : (uint64_t)a;
    uint64_t ub = b < 0 ? (uint64_t)(-(b + 1)) + 1ULL : (uint64_t)b;
    uint64_t r = 0ULL;
    (void)udivmod64(ua, ub, &r);
    return neg_a ? -(int64_t)r : (int64_t)r;
}

void __slime_ldivmod_c(uint32_t *out, uint32_t a_lo, uint32_t a_hi, uint32_t b_lo, uint32_t b_hi) {
    int64_t a = (int64_t)(((uint64_t)a_hi << 32) | (uint64_t)a_lo);
    int64_t b = (int64_t)(((uint64_t)b_hi << 32) | (uint64_t)b_lo);
    uint64_t q = (uint64_t)__divdi3(a, b);
    uint64_t r = (uint64_t)slime_sremdi3(a, b);
    out[0] = (uint32_t)(q & 0xFFFFFFFFULL);
    out[1] = (uint32_t)(q >> 32);
    out[2] = (uint32_t)(r & 0xFFFFFFFFULL);
    out[3] = (uint32_t)(r >> 32);
}

/* ARM EABI __aeabi_ldivmod: in (r0:r1 = num, r2:r3 = den); out (r0:r1 = quot, r2:r3 = rem).
 * Preserves 8-byte SP alignment across the call. */
__asm__(
    ".syntax unified\n"
    ".thumb\n"
    ".global __aeabi_ldivmod\n"
    ".type __aeabi_ldivmod, %function\n"
    ".thumb_func\n"
    "__aeabi_ldivmod:\n"
    "    push {r4, lr}\n"
    "    sub sp, sp, #24\n"
    "    str r3, [sp, #0]\n"
    "    mov r3, r2\n"
    "    mov r2, r1\n"
    "    mov r1, r0\n"
    "    add r0, sp, #8\n"
    "    bl __slime_ldivmod_c\n"
    "    ldr r0, [sp, #8]\n"
    "    ldr r1, [sp, #12]\n"
    "    ldr r2, [sp, #16]\n"
    "    ldr r3, [sp, #20]\n"
    "    add sp, sp, #24\n"
    "    pop {r4, pc}\n"
);

void __aeabi_memclr4(void *dst, size_t n) {
    uint8_t *p = (uint8_t *)dst;
    for (size_t i = 0; i < n; ++i) p[i] = 0;
}

/* Single-core bare-metal TLS base (timer ISR never invokes foreground Slime step()). */
static _Alignas(8) uint8_t slime_single_core_tcb[16];
void *__aeabi_read_tp(void) {
    return slime_single_core_tcb;
}
#endif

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
