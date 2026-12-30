// E07 experiment: deterministic 2D physics worlds modelled directly on
// std/physics2d.slime (Body2D, integrate_bodies, resolve_collisions,
// bounce_bounds) and seeded with the xorshift64 generator from std/sim.slime.
//
// One world is a snapshot of 8 bodies plus the per-copy gravity_x change
// (the kind of per-fork parameter change W03 describes). 1,000 copies are
// generated from one base snapshot.
#ifndef E07_WORLD_H
#define E07_WORLD_H

#include <stdint.h>
#include <stddef.h>

#define E07_BODIES 8
#define E07_DEFAULT_COPIES 1000
#define E07_DEFAULT_TICKS 240

// All values are IEEE-754 binary32. No fast-math, no FMA contraction.
typedef struct {
    float px;
    float py;
    float vx;
    float vy;
    float radius;
    float inv_mass;
    float restitution;
} Body;

typedef struct {
    float gravity_x;
    Body bodies[E07_BODIES];
} World;

typedef struct {
    uint64_t state;
} XorShift64;

static inline uint64_t xorshift64_next(XorShift64 *rng) {
    uint64_t x = rng->state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    rng->state = x;
    return x;
}

static inline float rand_unit(XorShift64 *rng) {
    // Top 24 bits map exactly into [0, 1) as binary32.
    uint32_t bits = (uint32_t)(xorshift64_next(rng) >> 40);
    return (float)bits * (1.0f / 16777216.0f);
}

static inline float rand_range(XorShift64 *rng, float lo, float hi) {
    return lo + (hi - lo) * rand_unit(rng);
}

static inline float clamp_f32(float x, float lo, float hi) {
    // Same branch form as std math clamp for finite inputs.
    if (x < lo) return lo;
    if (x > hi) return hi;
    return x;
}

// Build one base snapshot, then 1,000 copies that each change gravity_x
// linearly from -3.0 to +3.0 while keeping the same bodies. Both the scalar
// reference and the SIMD packed path read these exact bits.
static inline void build_worlds(World *worlds, int count) {
    XorShift64 rng = {0x9e3779b97f4a7c15ULL};
    World base;
    base.gravity_x = 0.0f;
    for (int i = 0; i < E07_BODIES; i++) {
        Body *b = &base.bodies[i];
        b->px = rand_range(&rng, -5.0f, 5.0f);
        b->py = rand_range(&rng, -2.0f, 6.0f);
        b->vx = rand_range(&rng, -3.0f, 3.0f);
        b->vy = rand_range(&rng, -3.0f, 3.0f);
        b->radius = rand_range(&rng, 0.7f, 1.4f);
        b->inv_mass = (i >= E07_BODIES - 2) ? 0.0f : rand_range(&rng, 1.0f, 2.0f);
        b->restitution = rand_range(&rng, 0.2f, 0.9f);
    }
    // Two static bodies placed apart so the inv_sum <= 0 branch is exercised
    // without starting on top of the dynamic cluster.
    base.bodies[E07_BODIES - 2].px = -6.0f;
    base.bodies[E07_BODIES - 2].py = -6.0f;
    base.bodies[E07_BODIES - 2].radius = 1.2f;
    base.bodies[E07_BODIES - 1].px = 6.0f;
    base.bodies[E07_BODIES - 1].py = 6.0f;
    base.bodies[E07_BODIES - 1].radius = 1.2f;

    for (int w = 0; w < count; w++) {
        worlds[w] = base;
        if (count > 1) {
            float t = (float)w / (float)(count - 1);
            worlds[w].gravity_x = -3.0f + 6.0f * t;
        }
    }
}

// Scalar lone-world simulation: one world at a time, matching
// std/physics2d.slime's arithmetic order and branches.
void scalar_run_all(const World *init, int count, int ticks, World *out);

// Packed 4-worlds-per-NEON-register simulation with bitwise lane masks.
void packed_run_all(const World *init, int count, int ticks, World *out);

#ifdef E07_STATS
void packed_stats_print(void);
#endif

#endif
