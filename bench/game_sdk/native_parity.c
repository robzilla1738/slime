#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "game_sdk.h"

/*
 * Native ARM64 C harness linked directly against Slime-compiled libgame_sdk.a.
 * Executes the exact same Platformer, Racer, Arena 200-tick and 1M-tick traces
 * as WebAssembly to verify bit-for-bit cross-engine determinism.
 */

static uint32_t arena_input(uint32_t tick, uint32_t player) {
    uint32_t s = (tick * 2654435761u) + (player * 40503u);
    uint32_t mask = 0;
    if (s & 1u) mask |= 2u; else if (s & 2u) mask |= 1u;
    if (s & 4u) mask |= 4u; else if (s & 8u) mask |= 8u;
    if ((s & 31u) == 0u) mask |= 32u;
    return mask;
}

static void print_hex(const char *name, const uint32_t *w, size_t n) {
    SlimeSlice_U32 s = { w, n };
    uint32_t lo = game_header_get(s, 22);
    uint32_t hi = game_header_get(s, 23);
    printf("%s=%08x%08x\n", name, hi, lo);
}

int main(void) {
    /* 1. Platformer (120 + 30 ticks with hot edit at t=40 and plugin 77) */
    uint32_t pw = game_world_words(16);
    uint32_t *p = (uint32_t *)calloc(pw, sizeof(uint32_t));
    SlimeMutSlice_U32 pm = { p, pw };
    game_world_init(pm, 16, 0, 101);
    game_spawn(pm, 0, 1, 5, 0, 1200, 0, 300, 500, 300, 1);
    game_spawn(pm, 1, 2, 1, 0, 0, 0, 12000, 400, 2000, 0);
    uint32_t p2g = game_spawn(pm, 2, 2, 1, 2200, 900, 0, 800, 200, 800, 2);
    game_spawn(pm, 3, 3, 8, 1400, 1100, 0, 300, 300, 300, 3);
    game_spawn(pm, 4, 3, 8, 2400, 1450, 0, 300, 300, 300, 3);
    game_attach_plugin(pm, 77, 1, 0);
    for (uint32_t t = 0; t < 120; t++) {
        uint32_t inp = 0;
        if (t >= 10 && t < 95) inp |= 2u;
        if (t == 24 || t == 55) inp |= 16u | 32u;
        game_step(pm, inp, 0, 0, 0);
        if (t == 40) game_hot_edit(pm, 2, p2g, 2600, 800, 0, 900, 200, 800, 4);
    }
    for (uint32_t t = 0; t < 30; t++) game_step(pm, 1u, 0, 0, 0);
    print_hex("platformer", p, pw);
    free(p);

    /* 2. Racer (150 ticks with hot edit at t=60) */
    uint32_t rw = game_world_words(16);
    uint32_t *r = (uint32_t *)calloc(rw, sizeof(uint32_t));
    SlimeMutSlice_U32 rm = { r, rw };
    game_world_init(rm, 16, 1, 202);
    game_spawn(rm, 0, 1, 5, 0, 400, 0, 500, 350, 900, 1);
    game_spawn(rm, 1, 4, 5, 1800, 400, 0, 500, 350, 900, 2);
    uint32_t padg = game_spawn(rm, 2, 2, 32, 0, 300, 2800, 900, 400, 900, 3);
    game_spawn(rm, 3, 2, 1, -2600, 500, 0, 400, 800, 120000, 0);
    game_spawn(rm, 4, 2, 1, 2600, 500, 0, 400, 800, 120000, 0);
    game_spawn(rm, 5, 2, 16, 1800, 400, 6000, 400, 400, 400, 4);
    for (uint32_t t = 0; t < 150; t++) {
        uint32_t p0 = 4u | ((t >= 30 && t < 50) ? 32u : 0u) | ((t >= 70 && t < 82) ? 2u : 0u);
        uint32_t p1 = 4u | ((t >= 10 && t < 35) ? 1u : 0u);
        game_step(rm, p0, p1, 0, 0);
        if (t == 60) game_hot_edit(rm, 2, padg, 300, 300, 12000, 1000, 400, 900, 5);
    }
    print_hex("racer", r, rw);
    free(r);

    /* 3. Arena 200 ticks & 1,000,000 ticks */
    uint32_t aw = game_world_words(8);
    uint32_t *a = (uint32_t *)calloc(aw, sizeof(uint32_t));
    SlimeMutSlice_U32 am = { a, aw };
    game_world_init(am, 8, 2, 303);
    game_spawn(am, 0, 1, 5, -1500, 400, -1500, 350, 400, 350, 1);
    game_spawn(am, 1, 1, 5,  1500, 400, -1500, 350, 400, 350, 2);
    game_spawn(am, 2, 1, 5, -1500, 400,  1500, 350, 400, 350, 3);
    game_spawn(am, 3, 1, 5,  1500, 400,  1500, 350, 400, 350, 4);
    game_spawn(am, 4, 2, 1, 0, 400, 0, 600, 500, 600, 0);
    for (uint32_t t = 0; t < 200; t++) {
        game_step(am, arena_input(t, 0), arena_input(t, 1), arena_input(t, 2), arena_input(t, 3));
    }
    print_hex("arena200", a, aw);

    game_world_init(am, 8, 2, 909);
    game_spawn(am, 0, 1, 5, -1500, 400, -1500, 350, 400, 350, 1);
    game_spawn(am, 1, 1, 5,  1500, 400, -1500, 350, 400, 350, 2);
    game_spawn(am, 2, 1, 5, -1500, 400,  1500, 350, 400, 350, 3);
    game_spawn(am, 3, 1, 5,  1500, 400,  1500, 350, 400, 350, 4);
    game_spawn(am, 4, 2, 1, 0, 400, 0, 600, 500, 600, 0);
    for (uint32_t t = 0; t < 1000000u; t++) {
        game_step(am, arena_input(t, 0), arena_input(t, 1), arena_input(t, 2), arena_input(t, 3));
    }
    print_hex("arena1m", a, aw);
    free(a);
    return 0;
}
