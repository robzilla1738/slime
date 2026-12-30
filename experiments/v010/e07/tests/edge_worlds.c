// E07 edge-world bit-exactness checks (added by reviewer kelp after the merge).
//
// Builds worlds that force coincident, touching, static/dynamic, boundary and
// clamped-restitution branches, groups them in several lane orders and counts
// (including non-multiples of 4), and checks packed vs scalar bit for bit.
//
// Known prototype limitation, outside the 1,000-copy generator: negative-zero
// restitution (-0.0, allowed by `>= 0.0`) makes scalar.c's branch clamp and
// packed.c's vminq/vmaxq disagree on the sign of zero. W03 must define the
// signed-zero clamp contract before shipping a feature.
#include "world.h"

#include <stdio.h>
#include <string.h>

static uint32_t bits(float x) {
    uint32_t b;
    memcpy(&b, &x, sizeof(b));
    return b;
}

static Body body(float px, float py, float vx, float vy, float r, float im, float e) {
    Body b = {px, py, vx, vy, r, im, e};
    return b;
}

static int same_world(const World *a, const World *b) {
    if (bits(a->gravity_x) != bits(b->gravity_x)) return 0;
    for (int i = 0; i < E07_BODIES; i++) {
        const Body *x = &a->bodies[i], *y = &b->bodies[i];
        if (bits(x->px) != bits(y->px) || bits(x->py) != bits(y->py) ||
            bits(x->vx) != bits(y->vx) || bits(x->vy) != bits(y->vy) ||
            bits(x->radius) != bits(y->radius) ||
            bits(x->inv_mass) != bits(y->inv_mass) ||
            bits(x->restitution) != bits(y->restitution)) return 0;
    }
    return 1;
}

static World make_world(int kind, float gx) {
    World w;
    memset(&w, 0, sizeof(w));
    w.gravity_x = gx;
    for (int i = 0; i < E07_BODIES; i++) {
        w.bodies[i] = body(30.0f + (float)i, 30.0f + (float)i, 0.0f, 0.0f,
                           0.5f, 1.0f, 0.5f);
    }
    switch (kind) {
    case 0: // coincident dynamic circles, approaching each other
        w.bodies[0] = body(0.0f, 0.0f, 1.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[1] = body(0.0f, 0.0f, -1.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        break;
    case 1: // exactly touching (dist_sq == min_dist^2)
        w.bodies[0] = body(-1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[1] = body(1.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        break;
    case 2: // static first, dynamic second, overlapping
        w.bodies[0] = body(0.0f, 0.0f, 0.0f, 0.0f, 2.0f, 0.0f, 0.2f);
        w.bodies[1] = body(1.0f, 0.0f, -2.0f, 0.0f, 2.0f, 1.5f, 0.8f);
        break;
    case 3: // dynamic first, static second, overlapping
        w.bodies[0] = body(1.0f, 0.0f, -2.0f, 0.0f, 2.0f, 1.5f, 0.8f);
        w.bodies[1] = body(0.0f, 0.0f, 0.0f, 0.0f, 2.0f, 0.0f, 0.2f);
        break;
    case 4: // two static circles overlapping (inv_sum == 0)
        w.bodies[0] = body(0.0f, 0.0f, 0.0f, 0.0f, 2.0f, 0.0f, 0.2f);
        w.bodies[1] = body(1.0f, 0.0f, 0.0f, 0.0f, 2.0f, 0.0f, 0.2f);
        break;
    case 5: // all four bounds with outward velocities, plus huge radius
        w.bodies[0] = body(-7.5f, 0.0f, -5.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[1] = body(7.5f, 0.0f, 5.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[2] = body(0.0f, -7.5f, 0.0f, -5.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[3] = body(0.0f, 7.5f, 0.0f, 5.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[4] = body(0.0f, 0.0f, 0.0f, 0.0f, 20.0f, 1.0f, 0.5f);
        break;
    case 6: // restitution > 1 clamps; restitution 0
        w.bodies[0] = body(-7.5f, 0.0f, -5.0f, 0.0f, 1.0f, 1.0f, 9.0f);
        w.bodies[1] = body(7.5f, 0.0f, 5.0f, 0.0f, 1.0f, 1.0f, 0.0f);
        break;
    case 7: // exact boundary equality (strict comparisons)
        w.bodies[0] = body(-7.0f, -7.0f, -1.0f, -1.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[1] = body(7.0f, 7.0f, 1.0f, 1.0f, 1.0f, 1.0f, 0.5f);
        break;
    case 8: // tiny separations
        w.bodies[0] = body(0.0f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        w.bodies[1] = body(1e-7f, 0.0f, 0.0f, 0.0f, 1.0f, 1.0f, 0.5f);
        break;
    case 9: // all static
        for (int i = 0; i < E07_BODIES; i++) w.bodies[i].inv_mass = 0.0f;
        break;
    default:
        break;
    }
    return w;
}

int main(void) {
    enum { KINDS = 10, COPIES = 24 };
    World worlds[COPIES];
    float gx = -3.0f;
    for (int i = 0; i < COPIES; i++) {
        worlds[i] = make_world(i % KINDS, gx);
        gx += 0.25f;
    }
    const int ticks_list[] = {1, 2, 7, 240};
    int failures = 0;
    for (size_t ti = 0; ti < sizeof(ticks_list) / sizeof(ticks_list[0]); ti++) {
        int ticks = ticks_list[ti];
        World scalar[COPIES], packed[COPIES], again[COPIES];
        scalar_run_all(worlds, COPIES, ticks, scalar);
        scalar_run_all(worlds, COPIES, ticks, again);
        for (int i = 0; i < COPIES; i++) {
            if (!same_world(&scalar[i], &again[i])) {
                printf("FAIL scalar nondeterminism world %d ticks %d\n", i, ticks);
                failures++;
            }
        }
        for (int order = 0; order < 3; order++) {
            World input[COPIES];
            for (int i = 0; i < COPIES; i++) {
                int src = order == 0 ? i : (order == 1 ? COPIES - 1 - i : (i * 5) % COPIES);
                input[i] = worlds[src];
            }
            for (int count = 1; count <= COPIES; count += (order == 2 ? 5 : 1)) {
                scalar_run_all(input, count, ticks, scalar);
                packed_run_all(input, count, ticks, packed);
                int bad = 0;
                for (int i = 0; i < count; i++) {
                    if (!same_world(&scalar[i], &packed[i])) bad++;
                }
                if (bad) {
                    printf("FAIL order=%d count=%d ticks=%d mismatched=%d\n",
                           order, count, ticks, bad);
                    failures++;
                }
            }
        }
    }
    if (failures == 0) {
        printf("EDGE WORLDS PASSED: %d shapes, ticks 1/2/7/240, 3 orders, counts 1..%d bit-exact\n",
               KINDS, COPIES);
    }
    return failures == 0 ? 0 : 1;
}
