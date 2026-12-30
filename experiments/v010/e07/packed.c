// Packed 4-worlds-per-register SIMD physics for E07 (ARM64 NEON, 128-bit).
//
// Each vector lane is one copy of the world. All branches are predicated with
// bitwise selects; a pair/body vector is skipped only when no lane is active.
// Arithmetic is the same IEEE-754 binary32 operation sequence as scalar.c,
// with -ffp-contract=off so compiler contraction cannot change rounding.
#include "world.h"

#include <arm_neon.h>

typedef struct {
    float32x4_t px;
    float32x4_t py;
    float32x4_t vx;
    float32x4_t vy;
    float32x4_t radius;
    float32x4_t inv_mass;
    float32x4_t restitution;
} VBody;

typedef struct {
    float32x4_t gravity_x;
    VBody bodies[E07_BODIES];
} VWorld;

#ifdef E07_STATS
#include <inttypes.h>
#include <stdio.h>
static struct {
    uint64_t pair_vectors;
    uint64_t pair_active_vectors;
    uint64_t pair_active_lanes;
    uint64_t pair_lane_hist[5];
    uint64_t impulse_vectors;
    uint64_t impulse_lanes;
    uint64_t impulse_lane_hist[5];
    uint64_t bounce_body_vectors;
    uint64_t bounce_bound_lanes[4];
    uint64_t bounce_impact_lanes;
    uint64_t integrate_body_vectors;
    uint64_t integrate_active_lanes;
} g_stats;

static inline uint32_t active_lanes(uint32x4_t mask) {
    return vaddvq_u32(vshrq_n_u32(mask, 31));
}
#endif

static inline float32x4_t clamp_v(float32x4_t x, float lo, float hi) {
    float32x4_t lo_v = vdupq_n_f32(lo);
    float32x4_t hi_v = vdupq_n_f32(hi);
    return vminq_f32(vmaxq_f32(x, lo_v), hi_v);
}

static inline void load4(const World *src, VWorld *dst) {
    float tmp[4];
    for (int lane = 0; lane < 4; lane++) {
        tmp[lane] = src[lane].gravity_x;
    }
    dst->gravity_x = vld1q_f32(tmp);
    for (int i = 0; i < E07_BODIES; i++) {
        VBody *vb = &dst->bodies[i];
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].px;
        vb->px = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].py;
        vb->py = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].vx;
        vb->vx = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].vy;
        vb->vy = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].radius;
        vb->radius = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].inv_mass;
        vb->inv_mass = vld1q_f32(tmp);
        for (int lane = 0; lane < 4; lane++) tmp[lane] = src[lane].bodies[i].restitution;
        vb->restitution = vld1q_f32(tmp);
    }
}

static inline void store4(const VWorld *src, World *dst) {
    float tmp[4];
    vst1q_f32(tmp, src->gravity_x);
    for (int lane = 0; lane < 4; lane++) dst[lane].gravity_x = tmp[lane];
    for (int i = 0; i < E07_BODIES; i++) {
        const VBody *vb = &src->bodies[i];
        vst1q_f32(tmp, vb->px);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].px = tmp[lane];
        vst1q_f32(tmp, vb->py);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].py = tmp[lane];
        vst1q_f32(tmp, vb->vx);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].vx = tmp[lane];
        vst1q_f32(tmp, vb->vy);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].vy = tmp[lane];
        vst1q_f32(tmp, vb->radius);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].radius = tmp[lane];
        vst1q_f32(tmp, vb->inv_mass);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].inv_mass = tmp[lane];
        vst1q_f32(tmp, vb->restitution);
        for (int lane = 0; lane < 4; lane++) dst[lane].bodies[i].restitution = tmp[lane];
    }
}

static void step_world_packed(VWorld *world, int ticks) {
    const float32x4_t dt = vdupq_n_f32(1.0f / 60.0f);
    const float32x4_t damp = vdupq_n_f32(clamp_f32(0.995f, 0.0f, 1.0f));
    const float32x4_t gy = vdupq_n_f32(-9.8f);
    const float32x4_t zero = vdupq_n_f32(0.0f);
    const float32x4_t one = vdupq_n_f32(1.0f);
    const float32x4_t min_x = vdupq_n_f32(-8.0f);
    const float32x4_t max_x = vdupq_n_f32(8.0f);
    const float32x4_t min_y = vdupq_n_f32(-8.0f);
    const float32x4_t max_y = vdupq_n_f32(8.0f);

    for (int tick = 0; tick < ticks; tick++) {
        // integrate_bodies
        float32x4_t gdt_x = vmulq_f32(world->gravity_x, dt);
        float32x4_t gdt_y = vmulq_f32(gy, dt);
        for (int i = 0; i < E07_BODIES; i++) {
            VBody *b = &world->bodies[i];
            uint32x4_t dyn = vcgtq_f32(b->inv_mass, zero);
#ifdef E07_STATS
            g_stats.integrate_body_vectors++;
            g_stats.integrate_active_lanes += active_lanes(dyn);
#endif
            if (vmaxvq_u32(dyn) == 0) continue;
            float32x4_t nvx = vmulq_f32(vaddq_f32(b->vx, gdt_x), damp);
            float32x4_t nvy = vmulq_f32(vaddq_f32(b->vy, gdt_y), damp);
#ifdef E07_MUTANT_FMA
            float32x4_t npx = vfmaq_f32(b->px, nvx, dt);
            float32x4_t npy = vfmaq_f32(b->py, nvy, dt);
#else
            float32x4_t npx = vaddq_f32(b->px, vmulq_f32(nvx, dt));
            float32x4_t npy = vaddq_f32(b->py, vmulq_f32(nvy, dt));
#endif
            b->vx = vbslq_f32(dyn, nvx, b->vx);
            b->vy = vbslq_f32(dyn, nvy, b->vy);
            b->px = vbslq_f32(dyn, npx, b->px);
            b->py = vbslq_f32(dyn, npy, b->py);
        }

        // resolve_collisions
        for (int i = 0; i < E07_BODIES; i++) {
            for (int j = i + 1; j < E07_BODIES; j++) {
                VBody *a = &world->bodies[i];
                VBody *b = &world->bodies[j];

                float32x4_t inv_sum = vaddq_f32(a->inv_mass, b->inv_mass);
                uint32x4_t m_ok = vcgtq_f32(inv_sum, zero);
                float32x4_t dx = vsubq_f32(b->px, a->px);
                float32x4_t dy = vsubq_f32(b->py, a->py);
                float32x4_t dist_sq = vaddq_f32(vmulq_f32(dx, dx), vmulq_f32(dy, dy));
                float32x4_t min_dist = vaddq_f32(a->radius, b->radius);
                float32x4_t min_sq = vmulq_f32(min_dist, min_dist);
                // Proceed where min_dist > 0 and !(dist_sq >= min_sq), matching
                // the scalar early return `min_dist <= 0 || dist_sq >= min_sq`.
                uint32x4_t m_proceed =
                    vandq_u32(vcgtq_f32(min_dist, zero),
                              vmvnq_u32(vcgeq_f32(dist_sq, min_sq)));
                uint32x4_t m_pre = vandq_u32(m_ok, m_proceed);
#ifdef E07_STATS
                g_stats.pair_vectors++;
                {
                    uint32_t pre_lanes = active_lanes(m_pre);
                    if (pre_lanes > 0) {
                        g_stats.pair_active_vectors++;
                        g_stats.pair_active_lanes += pre_lanes;
                        g_stats.pair_lane_hist[pre_lanes]++;
                    }
                }
#endif
                if (vmaxvq_u32(m_pre) == 0) {
                    continue;
                }

                uint32x4_t m_pos = vcgtq_f32(dist_sq, zero);
                float32x4_t d = vsqrtq_f32(dist_sq);
                float32x4_t nx = vbslq_f32(m_pos, vdivq_f32(dx, d), one);
                float32x4_t ny = vbslq_f32(m_pos, vdivq_f32(dy, d), zero);
                float32x4_t dist = vbslq_f32(m_pos, d, zero);
                float32x4_t pen = vsubq_f32(min_dist, dist);

                float32x4_t a_scale =
                    vmulq_f32(pen, vdivq_f32(a->inv_mass, inv_sum));
                float32x4_t b_scale =
                    vmulq_f32(pen, vdivq_f32(b->inv_mass, inv_sum));
                float32x4_t a_npx = vsubq_f32(a->px, vmulq_f32(nx, a_scale));
                float32x4_t a_npy = vsubq_f32(a->py, vmulq_f32(ny, a_scale));
                float32x4_t b_npx = vaddq_f32(b->px, vmulq_f32(nx, b_scale));
                float32x4_t b_npy = vaddq_f32(b->py, vmulq_f32(ny, b_scale));
                a->px = vbslq_f32(m_pre, a_npx, a->px);
                a->py = vbslq_f32(m_pre, a_npy, a->py);
                b->px = vbslq_f32(m_pre, b_npx, b->px);
                b->py = vbslq_f32(m_pre, b_npy, b->py);

                float32x4_t rel_vx = vsubq_f32(b->vx, a->vx);
                float32x4_t rel_vy = vsubq_f32(b->vy, a->vy);
                float32x4_t vn =
                    vaddq_f32(vmulq_f32(rel_vx, nx), vmulq_f32(rel_vy, ny));
                uint32x4_t m_imp = vandq_u32(m_pre, vcltq_f32(vn, zero));
#ifdef E07_STATS
                {
                    uint32_t imp_lanes = active_lanes(m_imp);
                    if (imp_lanes > 0) {
                        g_stats.impulse_vectors++;
                        g_stats.impulse_lanes += imp_lanes;
                        g_stats.impulse_lane_hist[imp_lanes]++;
                    }
                }
#endif
                if (vmaxvq_u32(m_imp) != 0) {
                    float32x4_t e = clamp_v(vminq_f32(a->restitution, b->restitution),
                                            0.0f, 1.0f);
                    float32x4_t j = vdivq_f32(
                        vmulq_f32(vnegq_f32(vaddq_f32(one, e)), vn), inv_sum);
                    float32x4_t ix = vmulq_f32(nx, j);
                    float32x4_t iy = vmulq_f32(ny, j);
                    float32x4_t a_nvx =
                        vsubq_f32(a->vx, vmulq_f32(ix, a->inv_mass));
                    float32x4_t a_nvy =
                        vsubq_f32(a->vy, vmulq_f32(iy, a->inv_mass));
                    float32x4_t b_nvx =
                        vaddq_f32(b->vx, vmulq_f32(ix, b->inv_mass));
                    float32x4_t b_nvy =
                        vaddq_f32(b->vy, vmulq_f32(iy, b->inv_mass));
                    a->vx = vbslq_f32(m_imp, a_nvx, a->vx);
                    a->vy = vbslq_f32(m_imp, a_nvy, a->vy);
                    b->vx = vbslq_f32(m_imp, b_nvx, b->vx);
                    b->vy = vbslq_f32(m_imp, b_nvy, b->vy);
                }
            }
        }

        // bounce_bounds
        for (int i = 0; i < E07_BODIES; i++) {
            VBody *b = &world->bodies[i];
            uint32x4_t dyn = vcgtq_f32(b->inv_mass, zero);
#ifdef E07_STATS
            g_stats.bounce_body_vectors++;
#endif
            if (vmaxvq_u32(dyn) == 0) continue;
            float32x4_t e = clamp_v(b->restitution, 0.0f, 1.0f);

            uint32x4_t xmin = vandq_u32(
                dyn, vcltq_f32(vsubq_f32(b->px, b->radius), min_x));
#ifdef E07_STATS
            g_stats.bounce_bound_lanes[0] += active_lanes(xmin);
#endif
            float32x4_t npx1 = vbslq_f32(xmin, vaddq_f32(min_x, b->radius), b->px);
            uint32x4_t xmin_v = vandq_u32(xmin, vcltq_f32(b->vx, zero));
            float32x4_t nvx1 = vbslq_f32(
                xmin_v, vmulq_f32(vnegq_f32(b->vx), e), b->vx);

            uint32x4_t xmax = vandq_u32(
                vbicq_u32(dyn, xmin),
                vcgtq_f32(vaddq_f32(npx1, b->radius), max_x));
#ifdef E07_STATS
            g_stats.bounce_bound_lanes[1] += active_lanes(xmax);
#endif
            float32x4_t npx2 = vbslq_f32(xmax, vsubq_f32(max_x, b->radius), npx1);
            uint32x4_t xmax_v = vandq_u32(xmax, vcgtq_f32(b->vx, zero));
            float32x4_t nvx2 = vbslq_f32(
                xmax_v, vmulq_f32(vnegq_f32(b->vx), e), nvx1);
            b->px = npx2;
            b->vx = nvx2;

            uint32x4_t ymin = vandq_u32(
                dyn, vcltq_f32(vsubq_f32(b->py, b->radius), min_y));
#ifdef E07_STATS
            g_stats.bounce_bound_lanes[2] += active_lanes(ymin);
#endif
            float32x4_t npy1 = vbslq_f32(ymin, vaddq_f32(min_y, b->radius), b->py);
            uint32x4_t ymin_v = vandq_u32(ymin, vcltq_f32(b->vy, zero));
            float32x4_t nvy1 = vbslq_f32(
                ymin_v, vmulq_f32(vnegq_f32(b->vy), e), b->vy);

            uint32x4_t ymax = vandq_u32(
                vbicq_u32(dyn, ymin),
                vcgtq_f32(vaddq_f32(npy1, b->radius), max_y));
#ifdef E07_STATS
            g_stats.bounce_bound_lanes[3] += active_lanes(ymax);
#endif
            float32x4_t npy2 = vbslq_f32(ymax, vsubq_f32(max_y, b->radius), npy1);
            uint32x4_t ymax_v = vandq_u32(ymax, vcgtq_f32(b->vy, zero));
            float32x4_t nvy2 = vbslq_f32(
                ymax_v, vmulq_f32(vnegq_f32(b->vy), e), nvy1);
            b->py = npy2;
            b->vy = nvy2;
#ifdef E07_STATS
            g_stats.bounce_impact_lanes +=
                active_lanes(xmin_v) + active_lanes(xmax_v) +
                active_lanes(ymin_v) + active_lanes(ymax_v);
#endif
        }
    }
}

#ifdef E07_STATS
void packed_stats_print(void) {
    printf("STATS pair_vectors=%" PRIu64 " pair_active_vectors=%" PRIu64
           " pair_active_lanes=%" PRIu64 " pair_hist=%" PRIu64 ",%" PRIu64
           ",%" PRIu64 ",%" PRIu64 "\n",
           g_stats.pair_vectors, g_stats.pair_active_vectors,
           g_stats.pair_active_lanes, g_stats.pair_lane_hist[1],
           g_stats.pair_lane_hist[2], g_stats.pair_lane_hist[3],
           g_stats.pair_lane_hist[4]);
    printf("STATS impulse_vectors=%" PRIu64 " impulse_lanes=%" PRIu64
           " impulse_hist=%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 "\n",
           g_stats.impulse_vectors, g_stats.impulse_lanes,
           g_stats.impulse_lane_hist[1], g_stats.impulse_lane_hist[2],
           g_stats.impulse_lane_hist[3], g_stats.impulse_lane_hist[4]);
    printf("STATS bounce_body_vectors=%" PRIu64 " bounce_bound_lanes=%" PRIu64
           ",%" PRIu64 ",%" PRIu64 ",%" PRIu64 " bounce_impact_lanes=%" PRIu64
           "\n",
           g_stats.bounce_body_vectors, g_stats.bounce_bound_lanes[0],
           g_stats.bounce_bound_lanes[1], g_stats.bounce_bound_lanes[2],
           g_stats.bounce_bound_lanes[3], g_stats.bounce_impact_lanes);
    printf("STATS integrate_body_vectors=%" PRIu64
           " integrate_active_lanes=%" PRIu64 "\n",
           g_stats.integrate_body_vectors, g_stats.integrate_active_lanes);
}
#endif

void packed_run_all(const World *init, int count, int ticks, World *out) {
    int groups = count / 4;
    for (int g = 0; g < groups; g++) {
        VWorld vw;
        load4(init + g * 4, &vw);
        step_world_packed(&vw, ticks);
        store4(&vw, out + g * 4);
    }
    // Remainder worlds (none for 1,000) run one at a time through the packed
    // kernel with inactive lanes duplicated; kept for generality.
    for (int w = groups * 4; w < count; w++) {
        World lanes[4];
        lanes[0] = init[w];
        lanes[1] = init[w];
        lanes[2] = init[w];
        lanes[3] = init[w];
        VWorld vw;
        load4(lanes, &vw);
        step_world_packed(&vw, ticks);
        World res[4];
        store4(&vw, res);
        out[w] = res[0];
    }
}
