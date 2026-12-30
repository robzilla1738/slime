// Scalar lone-world physics reference for E07.
// Compiled without fast-math and with -ffp-contract=off so every operation is
// an IEEE-754 binary32 round-to-nearest operation in source order.
#include "world.h"

#include <math.h>

static void resolve_circle_pair_scalar(Body *a, Body *b) {
    float inv_sum = a->inv_mass + b->inv_mass;
    if (inv_sum <= 0.0f) {
        return;
    }
    float dx = b->px - a->px;
    float dy = b->py - a->py;
    float dist_sq = dx * dx + dy * dy;
    float min_dist = a->radius + b->radius;
    if (min_dist <= 0.0f || dist_sq >= min_dist * min_dist) {
        return;
    }
    float nx;
    float ny;
    float dist;
    if (dist_sq > 0.0f) {
        float d = sqrtf(dist_sq);
        nx = dx / d;
        ny = dy / d;
        dist = d;
    } else {
        // Deterministic horizontal separation for coincident circles.
        nx = 1.0f;
        ny = 0.0f;
        dist = 0.0f;
    }
    float pen = min_dist - dist;

    float a_scale = pen * (a->inv_mass / inv_sum);
    a->px = a->px - nx * a_scale;
    a->py = a->py - ny * a_scale;
    float b_scale = pen * (b->inv_mass / inv_sum);
    b->px = b->px + nx * b_scale;
    b->py = b->py + ny * b_scale;

    float rel_vx = b->vx - a->vx;
    float rel_vy = b->vy - a->vy;
    float vn = rel_vx * nx + rel_vy * ny;
    if (vn < 0.0f) {
        float e = clamp_f32(a->restitution < b->restitution ? a->restitution : b->restitution,
                            0.0f, 1.0f);
        float j = -(1.0f + e) * vn / inv_sum;
        float ix = nx * j;
        float iy = ny * j;
        a->vx = a->vx - ix * a->inv_mass;
        a->vy = a->vy - iy * a->inv_mass;
        b->vx = b->vx + ix * b->inv_mass;
        b->vy = b->vy + iy * b->inv_mass;
    }
}

static void step_world_scalar(World *world, int ticks) {
    const float dt = 1.0f / 60.0f;
    const float damp = clamp_f32(0.995f, 0.0f, 1.0f);
    const float gravity_y = -9.8f;
    const float min_x = -8.0f;
    const float max_x = 8.0f;
    const float min_y = -8.0f;
    const float max_y = 8.0f;

    for (int tick = 0; tick < ticks; tick++) {
        // integrate_bodies
        float gdt_x = world->gravity_x * dt;
        float gdt_y = gravity_y * dt;
        for (int i = 0; i < E07_BODIES; i++) {
            Body *b = &world->bodies[i];
            if (b->inv_mass > 0.0f) {
                b->vx = (b->vx + gdt_x) * damp;
                b->vy = (b->vy + gdt_y) * damp;
                b->px = b->px + b->vx * dt;
                b->py = b->py + b->vy * dt;
            }
        }

        // resolve_collisions: every pair in insertion order.
        for (int i = 0; i < E07_BODIES; i++) {
            for (int j = i + 1; j < E07_BODIES; j++) {
                resolve_circle_pair_scalar(&world->bodies[i], &world->bodies[j]);
            }
        }

        // bounce_bounds
        for (int i = 0; i < E07_BODIES; i++) {
            Body *b = &world->bodies[i];
            if (b->inv_mass <= 0.0f) {
                continue;
            }
            float e = clamp_f32(b->restitution, 0.0f, 1.0f);
            if (b->px - b->radius < min_x) {
                b->px = min_x + b->radius;
                if (b->vx < 0.0f) {
                    b->vx = -b->vx * e;
                }
            } else if (b->px + b->radius > max_x) {
                b->px = max_x - b->radius;
                if (b->vx > 0.0f) {
                    b->vx = -b->vx * e;
                }
            }
            if (b->py - b->radius < min_y) {
                b->py = min_y + b->radius;
                if (b->vy < 0.0f) {
                    b->vy = -b->vy * e;
                }
            } else if (b->py + b->radius > max_y) {
                b->py = max_y - b->radius;
                if (b->vy > 0.0f) {
                    b->vy = -b->vy * e;
                }
            }
        }
    }
}

void scalar_run_all(const World *init, int count, int ticks, World *out) {
    for (int w = 0; w < count; w++) {
        World state = init[w];
        step_world_scalar(&state, ticks);
        out[w] = state;
    }
}
