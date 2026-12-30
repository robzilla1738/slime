/* Proof-first test for L11: zero-sized bump allocation on a full buffer. */
#include "slime_rt.h"
#include <setjmp.h>
#include <stdint.h>
#include <stdio.h>

static jmp_buf g_trap_jmp;
static volatile int g_trap_code = 0;

static void capture_trap(int32_t code, const char *msg, const char *file, uint32_t line) {
    (void)msg;
    (void)file;
    (void)line;
    g_trap_code = (int)code;
    longjmp(g_trap_jmp, 1);
}

int main(void) {
    _Alignas(16) uint8_t backing[16];
    SlimeBump bump;
    slime_bump_init(&bump, backing, sizeof(backing));
    void *one = slime_bump_alloc(&bump, 1, 1);
    slime_assert(one != NULL, "alloc 1 byte", __FILE__, __LINE__);
    /* Buffer has 15 bytes left (unaligned to 16); a zero-sized alloc needs 0 bytes! */
    void *zst = slime_bump_alloc(&bump, 0, 16);
    if (zst == NULL) {
        fprintf(stderr, "FAIL: slime_bump_alloc(0, 16) returned NULL on buffer with 15 bytes left\n");
        return 1;
    }
    if (((uintptr_t)zst % 16) != 0) {
        fprintf(stderr, "FAIL: slime_bump_alloc(0, 16) misaligned\n");
        return 1;
    }
    if (slime_bump_used(&bump) != 1) {
        fprintf(stderr, "FAIL: slime_bump_alloc(0, 16) wasted %zu bytes\n", slime_bump_used(&bump) - 1);
        return 1;
    }
    /* Forward reset (mark > offset, mark <= cap) must trap SLIME_TRAP_BOUNDS. */
    slime_set_trap_handler(capture_trap);
    g_trap_code = 0;
    if (setjmp(g_trap_jmp) == 0) {
        slime_bump_reset(&bump, 8);
        fprintf(stderr, "FAIL: slime_bump_reset allowed forward reset mark > offset\n");
        return 1;
    }
    slime_set_trap_handler(NULL);
    if (g_trap_code != SLIME_TRAP_BOUNDS || slime_bump_used(&bump) != 1) {
        fprintf(stderr, "FAIL: slime_bump_reset trap=%d used=%zu\n", g_trap_code, slime_bump_used(&bump));
        return 1;
    }
    printf("PASS: zero-sized bump alloc and forward-reset bounds trap\n");
    return 0;
}
