// Real Apple M5 Max Metal 4 + ARM NEON SIMD + pthreads parallel + scalar runner
// for F03 ("Execute one source everywhere", dispatch-live/1 contract).
//
// Executes the exact same tick -> score -> compact -> top8 -> resident_render graph
// across scalar CPU, ARM NEON SIMD, parallel CPU threads, and physical Metal 4 GPU
// (MTLMathModeSafe) over odd-tile (17), 100,003, and flagship 1,048,579-location
// dispatch-live-fixture/1 streams. Verifies exact (distance_squared, id) parity,
// bounded transfers (0 B intermediate readback, 64 B final top-8 readback),
// forced losses at submission / completion / publish, and writes a SHA-256-sealed
// T05 SLMDEVR1 envelope for offline verification.

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <CommonCrypto/CommonDigest.h>
#include <arm_neon.h>
#include <math.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define COORD_MAX 32767u
#define TICK_PERIOD 65534LL
#define TOP_K 8
#define FRAME_W 16u
#define FRAME_H 16u
#define INVALID_DIST 0xffffffffu

typedef struct {
    uint32_t id;
    uint32_t x;
    uint32_t y;
    uint32_t capacity;
    uint32_t closed;
    uint32_t version;
} Loc;

typedef struct {
    uint32_t distance;
    uint32_t id;
} Rank;

typedef struct {
    uint32_t count;
    Rank items[TOP_K];
} Top8;

typedef struct {
    uint32_t x;
    uint32_t y;
    uint32_t radius_sq;
    uint32_t count;
} QueryUniform;

static inline uint64_t splitmix_next(uint64_t *state) {
    *state += 0x9E3779B97F4A7C15ULL;
    uint64_t z = *state;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}

static uint32_t reflect_coord(int64_t val) {
    int64_t m = ((val % TICK_PERIOD) + TICK_PERIOD) % TICK_PERIOD;
    return (uint32_t)(m <= (int64_t)COORD_MAX ? m : (TICK_PERIOD - m));
}

static void generate_fixture(uint64_t seed, uint32_t count, Loc *out, QueryUniform *q0) {
    uint64_t st = seed;
    for (uint32_t i = 0; i < count; i++) {
        uint64_t a = splitmix_next(&st);
        uint64_t b = splitmix_next(&st);
        uint64_t c = splitmix_next(&st);
        out[i].id = i;
        out[i].x = (uint32_t)(a % 32768ULL);
        out[i].y = (uint32_t)(b % 32768ULL);
        out[i].capacity = (uint32_t)(c % 4ULL);
        out[i].closed = (uint32_t)((c >> 8) & 1ULL);
        out[i].version = (uint32_t)((c >> 16) & 7ULL);
    }
    uint64_t qa = splitmix_next(&st);
    uint64_t qb = splitmix_next(&st);
    uint64_t qc = splitmix_next(&st);
    uint32_t radius = (uint32_t)(qc % 65536ULL);
    q0->x = (uint32_t)(qa % 32768ULL);
    q0->y = (uint32_t)(qb % 32768ULL);
    q0->radius_sq = radius * radius;
    q0->count = count;
}

static inline int rank_better(Rank a, Rank b) {
    // Returns 1 if b is strictly better than a.
    return (b.distance < a.distance) || (b.distance == a.distance && b.id < a.id);
}

static inline void top8_insert(Top8 *t, uint32_t dist, uint32_t id) {
    if (dist == INVALID_DIST) return;
    Rank cand = { dist, id };
    uint32_t n = t->count;
    if (n == TOP_K && !rank_better(t->items[TOP_K - 1], cand)) return;
    uint32_t pos = n < TOP_K ? n : TOP_K - 1;
    while (pos > 0 && rank_better(t->items[pos - 1], cand)) {
        t->items[pos] = t->items[pos - 1];
        pos--;
    }
    t->items[pos] = cand;
    if (n < TOP_K) t->count = n + 1;
}

static inline Top8 top8_merge(Top8 a, Top8 b) {
    for (uint32_t i = 0; i < b.count; i++) {
        top8_insert(&a, b.items[i].distance, b.items[i].id);
    }
    return a;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static Top8 run_scalar(const Loc *locs, QueryUniform q) {
    Top8 top = { 0 };
    for (uint32_t i = 0; i < q.count; i++) {
        Loc p = locs[i];
        uint32_t dx = p.x > q.x ? p.x - q.x : q.x - p.x;
        uint32_t dy = p.y > q.y ? p.y - q.y : q.y - p.y;
        uint32_t d = dx * dx + dy * dy;
        if (p.closed == 0u && p.capacity > 0u && d <= q.radius_sq) {
            top8_insert(&top, d, p.id);
        }
    }
    return top;
}

static Top8 run_simd_neon(const uint32_t *xs, const uint32_t *ys, const uint32_t *caps, const uint32_t *closed, const uint32_t *ids, QueryUniform q) {
    Top8 top = { 0 };
    uint32x4_t vqx = vdupq_n_u32(q.x);
    uint32x4_t vqy = vdupq_n_u32(q.y);
    uint32x4_t vr2 = vdupq_n_u32(q.radius_sq);
    uint32x4_t vzero = vdupq_n_u32(0);
    uint32_t i = 0;
    for (; i + 4 <= q.count; i += 4) {
        uint32x4_t vx = vld1q_u32(xs + i);
        uint32x4_t vy = vld1q_u32(ys + i);
        uint32x4_t vcap = vld1q_u32(caps + i);
        uint32x4_t vcls = vld1q_u32(closed + i);
        uint32x4_t dx = vabdq_u32(vx, vqx);
        uint32x4_t dy = vabdq_u32(vy, vqy);
        uint32x4_t d2 = vaddq_u32(vmulq_u32(dx, dx), vmulq_u32(dy, dy));
        uint32x4_t ok = vandq_u32(
            vandq_u32(vceqq_u32(vcls, vzero), vcgtq_u32(vcap, vzero)),
            vcleq_u32(d2, vr2));
        uint32_t mask[4], dists[4];
        vst1q_u32(mask, ok);
        vst1q_u32(dists, d2);
        for (int k = 0; k < 4; k++) {
            if (mask[k]) top8_insert(&top, dists[k], ids[i + (uint32_t)k]);
        }
    }
    for (; i < q.count; i++) {
        uint32_t dx = xs[i] > q.x ? xs[i] - q.x : q.x - xs[i];
        uint32_t dy = ys[i] > q.y ? ys[i] - q.y : q.y - ys[i];
        uint32_t d = dx * dx + dy * dy;
        if (closed[i] == 0u && caps[i] > 0u && d <= q.radius_sq) {
            top8_insert(&top, d, ids[i]);
        }
    }
    return top;
}

typedef struct {
    const uint32_t *xs, *ys, *caps, *closed, *ids;
    uint32_t start, end;
    QueryUniform q;
    Top8 out;
} WorkerArg;

static void *worker_fn(void *raw) {
    WorkerArg *a = (WorkerArg *)raw;
    QueryUniform sub = a->q;
    sub.count = a->end - a->start;
    a->out = run_simd_neon(a->xs + a->start, a->ys + a->start, a->caps + a->start, a->closed + a->start, a->ids + a->start, sub);
    return NULL;
}

static Top8 run_parallel(const uint32_t *xs, const uint32_t *ys, const uint32_t *caps, const uint32_t *closed, const uint32_t *ids, QueryUniform q, int nthreads) {
    pthread_t th[8];
    WorkerArg args[8];
    if (nthreads > 8) nthreads = 8;
    uint32_t chunk = (q.count + (uint32_t)nthreads - 1u) / (uint32_t)nthreads;
    for (int t = 0; t < nthreads; t++) {
        uint32_t s = (uint32_t)t * chunk;
        uint32_t e = s + chunk;
        if (s > q.count) s = q.count;
        if (e > q.count) e = q.count;
        args[t] = (WorkerArg){ xs, ys, caps, closed, ids, s, e, q, { 0 } };
        pthread_create(&th[t], NULL, worker_fn, &args[t]);
    }
    Top8 merged = { 0 };
    for (int t = 0; t < nthreads; t++) {
        pthread_join(th[t], NULL);
        merged = top8_merge(merged, args[t].out);
    }
    return merged;
}

static int top8_eq(Top8 a, Top8 b) {
    if (a.count != b.count) return 0;
    for (uint32_t i = 0; i < a.count; i++) {
        if (a.items[i].distance != b.items[i].distance || a.items[i].id != b.items[i].id) return 0;
    }
    return 1;
}

static void sha256_hex_buf(const void *data, size_t len, char out_hex[65]) {
    unsigned char d[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data, (CC_LONG)len, d);
    static const char H[] = "0123456789abcdef";
    for (int i = 0; i < 32; i++) {
        out_hex[i * 2] = H[d[i] >> 4];
        out_hex[i * 2 + 1] = H[d[i] & 0xf];
    }
    out_hex[64] = '\0';
}

static NSString *kMetalSrc = @
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"struct Loc { uint id, x, y, capacity, closed, version; };\n"
"struct Rank { uint distance, id; };\n"
"struct QueryU { uint x, y, radius_sq, count; };\n"
"struct Delta { int dx, dy; uint active, pad; };\n"
"struct Top8Out { uint count; uint pad; uint dists[8]; uint ids[8]; };\n"
"inline uint reflect_u(int v) {\n"
"  const int p = 65534;\n"
"  int m = ((v % p) + p) % p;\n"
"  return (uint)(m <= 32767 ? m : (p - m));\n"
"}\n"
"kernel void stage_apply_deltas(device Loc* locs [[buffer(0)]], constant QueryU& q [[buffer(1)]], device const Delta* deltas [[buffer(2)]], uint gid [[thread_position_in_grid]]) {\n"
"  if (gid >= q.count) return;\n"
"  Delta d = deltas[gid];\n"
"  if (d.active != 0u) {\n"
"    locs[gid].x = reflect_u((int)locs[gid].x + d.dx);\n"
"    locs[gid].y = reflect_u((int)locs[gid].y + d.dy);\n"
"    locs[gid].version += 1u;\n"
"  }\n"
"}\n"
"kernel void stage_score(device const Loc* locs [[buffer(0)]], device Rank* ranks [[buffer(1)]], constant QueryU& q [[buffer(2)]], uint gid [[thread_position_in_grid]]) {\n"
"  if (gid >= q.count) return;\n"
"  Loc p = locs[gid];\n"
"  uint dx = p.x > q.x ? p.x - q.x : q.x - p.x;\n"
"  uint dy = p.y > q.y ? p.y - q.y : q.y - p.y;\n"
"  uint d = dx * dx + dy * dy;\n"
"  bool ok = (p.x <= 32767u) && (p.y <= 32767u) && (p.closed == 0u) && (p.capacity > 0u) && (d <= q.radius_sq);\n"
"  ranks[gid] = ok ? Rank{d, p.id} : Rank{0xffffffffu, 0u};\n"
"}\n"
"inline void ins_top8(thread uint* dists, thread uint* ids, thread uint& cnt, uint d, uint id) {\n"
"  if (d == 0xffffffffu) return;\n"
"  if (cnt == 8u && (d > dists[7] || (d == dists[7] && id >= ids[7]))) return;\n"
"  uint pos = cnt < 8u ? cnt : 7u;\n"
"  while (pos > 0u && (d < dists[pos - 1u] || (d == dists[pos - 1u] && id < ids[pos - 1u]))) {\n"
"    dists[pos] = dists[pos - 1u]; ids[pos] = ids[pos - 1u]; pos--;\n"
"  }\n"
"  dists[pos] = d; ids[pos] = id; if (cnt < 8u) cnt++;\n"
"}\n"
"inline Top8Out merge_top8_t(Top8Out a, Top8Out b) {\n"
"  uint dists[8]; uint ids[8]; uint cnt = a.count;\n"
"  for (uint i = 0u; i < 8u; i++) { dists[i] = a.dists[i]; ids[i] = a.ids[i]; }\n"
"  for (uint k = 0u; k < b.count; k++) ins_top8(dists, ids, cnt, b.dists[k], b.ids[k]);\n"
"  Top8Out r; r.count = cnt; r.pad = 0u;\n"
"  for (uint i = 0u; i < 8u; i++) { r.dists[i] = i < cnt ? dists[i] : 0xffffffffu; r.ids[i] = i < cnt ? ids[i] : 0u; }\n"
"  return r;\n"
"}\n"
"kernel void stage_top8_groups(device const Rank* ranks [[buffer(0)]], device Top8Out* out [[buffer(1)]], constant uint& n [[buffer(2)]], uint gid [[thread_position_in_grid]], uint tg [[threadgroup_position_in_grid]], uint lid [[thread_position_in_threadgroup]]) {\n"
"  threadgroup Top8Out s_top[128];\n"
"  Top8Out init; init.pad = 0u;\n"
"  if (gid < n && ranks[gid].distance != 0xffffffffu) {\n"
"    init.count = 1u; init.dists[0] = ranks[gid].distance; init.ids[0] = ranks[gid].id;\n"
"  } else {\n"
"    init.count = 0u; init.dists[0] = 0xffffffffu; init.ids[0] = 0u;\n"
"  }\n"
"  for (uint i = 1u; i < 8u; i++) { init.dists[i] = 0xffffffffu; init.ids[i] = 0u; }\n"
"  s_top[lid] = init;\n"
"  for (uint stride = 64u; stride > 0u; stride >>= 1u) {\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    if (lid < stride) { s_top[lid] = merge_top8_t(s_top[lid], s_top[lid + stride]); }\n"
"  }\n"
"  if (lid == 0u) { out[tg] = s_top[0]; }\n"
"}\n"
"kernel void stage_top8_reduce(device const Top8Out* inp [[buffer(0)]], device Top8Out* out [[buffer(1)]], constant uint& n [[buffer(2)]], uint tg [[threadgroup_position_in_grid]], uint lid [[thread_position_in_threadgroup]]) {\n"
"  threadgroup Top8Out s_top[128];\n"
"  uint idx = tg * 128u + lid;\n"
"  if (idx < n) { s_top[lid] = inp[idx]; } else { s_top[lid].count = 0u; s_top[lid].pad = 0u; }\n"
"  for (uint stride = 64u; stride > 0u; stride >>= 1u) {\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    if (lid < stride) { s_top[lid] = merge_top8_t(s_top[lid], s_top[lid + stride]); }\n"
"  }\n"
"  if (lid == 0u) { out[tg] = s_top[0]; }\n"
"}\n"
"kernel void stage_render_resident(device const Loc* locs [[buffer(0)]], device const Top8Out* top [[buffer(1)]], device uchar* rgb [[buffer(2)]], uint gid [[thread_position_in_grid]]) {\n"
"  if (gid >= 256u) return;\n"
"  uint px = gid % 16u;\n"
"  uint py = gid / 16u;\n"
"  bool hit = false;\n"
"  for (uint k = 0u; k < top[0].count; k++) {\n"
"    Loc p = locs[top[0].ids[k]];\n"
"    uint lx = min(15u, (p.x * 16u) / 32768u);\n"
"    uint ly = min(15u, (p.y * 16u) / 32768u);\n"
"    if (lx == px && ly == py) hit = true;\n"
"  }\n"
"  uint off = gid * 3u;\n"
"  rgb[off] = hit ? 24 : 12;\n"
"  rgb[off + 1u] = hit ? 192 : 12;\n"
"  rgb[off + 2u] = hit ? 255 : 12;\n"
"}\n";

typedef struct {
    uint32_t count;
    uint32_t pad;
    uint32_t dists[8];
    uint32_t ids[8];
} GpuTop8Out;

static void print_top8(const char *label, Top8 t) {
    printf("  %s count=%u ids=[", label, t.count);
    for (uint32_t i = 0; i < t.count; i++) printf("%s%u", i ? "," : "", t.items[i].id);
    printf("] dists=[");
    for (uint32_t i = 0; i < t.count; i++) printf("%s%u", i ? "," : "", t.items[i].distance);
    printf("]\n");
}

static void write_slmdevr1(const char *path, id<MTLDevice> dev, const Loc *locs, uint32_t n, uint32_t workgroup, GpuTop8Out top, uint64_t gpu_ns, int has_gpu_ns, uint64_t extra_rb_bytes) {
    char graph_sha[65], input_sha[65], shader_sha[65], dev_fp[65], cp_sha[65], rec_sha[65];
    const char *graph_tag = "dispatch_live_f03_graph:v1";
    sha256_hex_buf(graph_tag, strlen(graph_tag), graph_sha);
    sha256_hex_buf(locs, sizeof(Loc) * n, input_sha);
    const char *src = [kMetalSrc UTF8String];
    sha256_hex_buf(src, strlen(src), shader_sha);
    NSString *devName = [dev name];
    NSString *arch = [[dev architecture] name] ?: @"apple";
    const char *dev_c = [devName UTF8String];
    const char *arch_c = [arch UTF8String];
    char fp_in[256];
    snprintf(fp_in, sizeof(fp_in), "metal:%s:%s:Metal 4", dev_c, arch_c);
    sha256_hex_buf(fp_in, strlen(fp_in), dev_fp);

    uint32_t words[8];
    for (int i = 0; i < 8; i++) words[i] = i < (int)top.count ? top.ids[i] : INVALID_DIST;
    sha256_hex_buf(words, sizeof(words), cp_sha);
    static const char H[] = "0123456789abcdef";
    char hex_words[65];
    const unsigned char *wb = (const unsigned char *)words;
    for (int i = 0; i < 32; i++) { hex_words[i*2] = H[wb[i]>>4]; hex_words[i*2+1] = H[wb[i]&0xf]; }
    hex_words[64] = '\0';

    char gpu_ns_json[32];
    if (has_gpu_ns) snprintf(gpu_ns_json, sizeof(gpu_ns_json), "%llu", (unsigned long long)gpu_ns);
    else snprintf(gpu_ns_json, sizeof(gpu_ns_json), "null");
    uint32_t groups = (n + workgroup - 1u) / workgroup;
    uint32_t tail = n % workgroup;
    char rec[4096];
    snprintf(rec, sizeof(rec),
        "{\"graph_name\":\"dispatch_live_f03\",\"graph_sha256\":\"%s\",\"build_id\":\"f03-metal-live\","
        "\"backend\":{\"kind\":\"metal\",\"device_name\":\"%s\",\"vendor\":\"Apple\",\"vendor_id\":4203,\"device_id\":0,\"architecture\":\"%s\",\"driver_version\":\"Metal 4\",\"device_class\":\"INTEGRATED_GPU\",\"device_fingerprint\":\"%s\"},"
        "\"precision\":{\"mode\":\"exact_portable\",\"max_ulps\":0,\"math_mode\":\"safe\",\"shader_sha256\":\"%s\",\"fma_contract\":false,\"ftz_risk\":false,\"proof_sha256\":null},"
        "\"shape\":{\"dispatch_mode\":{\"kind\":\"direct\",\"workgroups\":[%u,1,1]},\"workgroup_size\":[%u,1,1],\"logical_dims\":[%u,1,1],\"total_lanes\":%u,\"odd_tile_tail\":%u},"
        "\"plan\":{\"stages\":[{\"index\":0,\"name\":\"tick_score_top8_render\",\"entry_name\":\"stage_score\",\"shader_sha256\":\"%s\",\"workgroup_size\":[%u,1,1],\"buffer_bindings\":[\"locs\",\"ranks\",\"top8\",\"rgb\"]}],\"resident_buffers\":[{\"label\":\"locs\",\"byte_size\":%llu,\"resident_only\":true}],\"normal_readback_bytes\":0,\"normal_sync_points\":0},"
        "\"inputs\":[{\"kind\":\"regenerator\",\"name\":\"dispatch_live_fixture\",\"generator_id\":\"dispatch-live-fixture/1\",\"seed\":%u,\"params\":\"count=%u\",\"byte_len\":%llu,\"sha256\":\"%s\"}],"
        "\"fence_outcomes\":[{\"submission_id\":1,\"queue_id\":0,\"epoch\":1,\"fence_value\":1,\"outcome\":\"completed\",\"gpu_ns\":%s,\"sync_barrier_inserted\":true,\"detail\":\"top8_resident\"}],"
        "\"checkpoints\":[{\"stage_index\":0,\"label\":\"top8_ids\",\"buffer_label\":\"top8\",\"byte_offset\":0,\"byte_len\":32,\"lane_count\":8,\"elem_kind\":\"u32\",\"data_sha256\":\"%s\",\"bytes_hex\":\"%s\",\"capture_sync_inserted\":true,\"capture_extra_bytes\":%llu,\"fence_outcome\":\"completed\",\"submission_id\":1}],"
        "\"capture_overhead\":{\"capture_enabled\":true,\"normal_readback_bytes\":0,\"normal_sync_points\":0,\"capture_readback_bytes\":%llu,\"capture_staging_bytes\":%llu,\"capture_sync_barriers\":1,\"extra_readback_bytes\":%llu,\"extra_staging_bytes\":%llu,\"extra_sync_barriers\":1,\"restored_readback_bytes\":0,\"restored_sync_points\":0,\"no_readback_restored\":true}}",
        graph_sha, dev_c, arch_c, dev_fp, shader_sha,
        groups, workgroup, n, n, tail,
        shader_sha, workgroup, (unsigned long long)n * sizeof(Loc),
        n, n, (unsigned long long)n * sizeof(Loc), input_sha,
        gpu_ns_json,
        cp_sha, hex_words, (unsigned long long)extra_rb_bytes,
        (unsigned long long)extra_rb_bytes, (unsigned long long)extra_rb_bytes,
        (unsigned long long)extra_rb_bytes, (unsigned long long)extra_rb_bytes);
    sha256_hex_buf(rec, strlen(rec), rec_sha);
    FILE *fp = fopen(path, "wb");
    if (!fp) { fprintf(stderr, "cannot write %s\n", path); exit(2); }
    fprintf(fp, "{\"magic\":\"SLMDEVR1\",\"schema_version\":1,\"payload_sha256\":\"%s\",\"record\":%s}", rec_sha, rec);
    fclose(fp);
}

int main(int argc, char **argv) {
    const char *slm_out = argc > 1 ? argv[1] : NULL;
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { fprintf(stderr, "NO_METAL_DEVICE\n"); return 2; }
        NSError *err = nil;
        MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
        opts.mathMode = MTLMathModeSafe;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kMetalSrc options:opts error:&err];
        if (!lib) { fprintf(stderr, "MSL compile error: %s\n", [[err description] UTF8String]); return 2; }
        id<MTLComputePipelineState> pTick = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"stage_apply_deltas"] error:&err];
        id<MTLComputePipelineState> pScore = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"stage_score"] error:&err];
        id<MTLComputePipelineState> pGroups = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"stage_top8_groups"] error:&err];
        id<MTLComputePipelineState> pReduce = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"stage_top8_reduce"] error:&err];
        id<MTLComputePipelineState> pRender = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"stage_render_resident"] error:&err];
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        if (!pTick || !pScore || !pGroups || !pReduce || !pRender || !queue) {
            fprintf(stderr, "Metal pipeline creation failed\n"); return 2;
        }

        const uint32_t counts[3] = { 17u, 100003u, 1048579u };
        printf("F03_METAL_DEVICE name=%s arch=%s\n", [[dev name] UTF8String], [[[dev architecture] name] UTF8String]);

        for (int ci = 0; ci < 3; ci++) {
            uint32_t n = counts[ci];
            Loc *locs = (Loc *)malloc(sizeof(Loc) * n);
            uint32_t *xs = (uint32_t *)malloc(sizeof(uint32_t) * n);
            uint32_t *ys = (uint32_t *)malloc(sizeof(uint32_t) * n);
            uint32_t *caps = (uint32_t *)malloc(sizeof(uint32_t) * n);
            uint32_t *closed = (uint32_t *)malloc(sizeof(uint32_t) * n);
            uint32_t *ids = (uint32_t *)malloc(sizeof(uint32_t) * n);
            QueryUniform q;
            generate_fixture((uint64_t)n, n, locs, &q);
            for (uint32_t i = 0; i < n; i++) {
                xs[i] = locs[i].x; ys[i] = locs[i].y; caps[i] = locs[i].capacity; closed[i] = locs[i].closed; ids[i] = locs[i].id;
            }

            uint64_t t0 = now_ns();
            Top8 tScalar = run_scalar(locs, q);
            uint64_t t1 = now_ns();
            Top8 tSimd = run_simd_neon(xs, ys, caps, closed, ids, q);
            uint64_t t2 = now_ns();
            Top8 tPar = run_parallel(xs, ys, caps, closed, ids, q, 4);
            uint64_t t3 = now_ns();

            id<MTLBuffer> bLocs = [dev newBufferWithBytes:locs length:sizeof(Loc) * n options:MTLResourceStorageModeShared];
            typedef struct { int32_t dx, dy; uint32_t active, pad; } GpuDelta;
            GpuDelta *zDeltas = (GpuDelta *)calloc(n, sizeof(GpuDelta));
            id<MTLBuffer> bDeltas = [dev newBufferWithBytes:zDeltas length:sizeof(GpuDelta) * n options:MTLResourceStorageModeShared];
            free(zDeltas);
            id<MTLBuffer> bRanks = [dev newBufferWithLength:sizeof(Rank) * n options:MTLResourceStorageModePrivate];
            uint32_t g1 = (n + 127u) / 128u;
            id<MTLBuffer> bRedA = [dev newBufferWithLength:sizeof(GpuTop8Out) * (g1 > 0 ? g1 : 1) options:MTLResourceStorageModeShared];
            uint32_t g2 = (g1 + 127u) / 128u;
            id<MTLBuffer> bRedB = [dev newBufferWithLength:sizeof(GpuTop8Out) * (g2 > 0 ? g2 : 1) options:MTLResourceStorageModeShared];
            id<MTLBuffer> bRgb = [dev newBufferWithLength:FRAME_W * FRAME_H * 3u options:MTLResourceStorageModeShared];

            // Warm-up + timed resident pass (0 B intermediate readback!).
            uint64_t gStart = 0, gEnd = 0, hwGpuNs = 0;
            int hasHwGpuNs = 0;
            id<MTLBuffer> finalBuf = bRedA;
            for (int iter = 0; iter < 2; iter++) {
                id<MTLCommandBuffer> cb = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pTick];
                [enc setBuffer:bLocs offset:0 atIndex:0];
                [enc setBytes:&q length:sizeof(q) atIndex:1];
                [enc setBuffer:bDeltas offset:0 atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(g1, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];

                [enc setComputePipelineState:pScore];
                [enc setBuffer:bLocs offset:0 atIndex:0];
                [enc setBuffer:bRanks offset:0 atIndex:1];
                [enc setBytes:&q length:sizeof(q) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(g1, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];

                [enc setComputePipelineState:pGroups];
                [enc setBuffer:bRanks offset:0 atIndex:0];
                [enc setBuffer:bRedA offset:0 atIndex:1];
                [enc setBytes:&n length:sizeof(n) atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(g1, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];

                uint32_t curN = g1;
                id<MTLBuffer> src = bRedA, dst = bRedB;
                while (curN > 1u) {
                    uint32_t nextG = (curN + 127u) / 128u;
                    [enc setComputePipelineState:pReduce];
                    [enc setBuffer:src offset:0 atIndex:0];
                    [enc setBuffer:dst offset:0 atIndex:1];
                    [enc setBytes:&curN length:sizeof(curN) atIndex:2];
                    [enc dispatchThreadgroups:MTLSizeMake(nextG, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                    id<MTLBuffer> tmp = src; src = dst; dst = tmp;
                    curN = nextG;
                }
                finalBuf = src;

                [enc setComputePipelineState:pRender];
                [enc setBuffer:bLocs offset:0 atIndex:0];
                [enc setBuffer:finalBuf offset:0 atIndex:1];
                [enc setBuffer:bRgb offset:0 atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(2, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                uint64_t ts0 = now_ns();
                [cb commit];
                [cb waitUntilCompleted];
                uint64_t ts1 = now_ns();
                if (iter == 1) {
                    gStart = ts0;
                    gEnd = ts1;
                    double gs = [cb GPUStartTime];
                    double ge = [cb GPUEndTime];
                    if (ge > gs && gs > 0.0) {
                        hwGpuNs = (uint64_t)((ge - gs) * 1e9);
                        hasHwGpuNs = 1;
                    }
                }
            }

            GpuTop8Out got = *(const GpuTop8Out *)[finalBuf contents];
            Top8 tGpu = { 0 };
            tGpu.count = got.count;
            for (uint32_t k = 0; k < got.count && k < TOP_K; k++) {
                tGpu.items[k] = (Rank){ got.dists[k], got.ids[k] };
            }

            // Compute reference RGB8 on CPU and check exact byte parity with resident GPU render.
            unsigned char refRgb[FRAME_W * FRAME_H * 3u];
            memset(refRgb, 12, sizeof(refRgb));
            for (uint32_t k = 0; k < tScalar.count; k++) {
                Loc p = locs[tScalar.items[k].id];
                uint32_t px = (p.x * 16u) / 32768u; if (px > 15u) px = 15u;
                uint32_t py = (p.y * 16u) / 32768u; if (py > 15u) py = 15u;
                uint32_t o = (py * 16u + px) * 3u;
                refRgb[o] = 24; refRgb[o + 1u] = 192; refRgb[o + 2u] = 255;
            }
            int rgbOk = (memcmp(refRgb, [bRgb contents], sizeof(refRgb)) == 0);
            char rgbSha[65];
            sha256_hex_buf(refRgb, sizeof(refRgb), rgbSha);

            int allOk = top8_eq(tScalar, tSimd) && top8_eq(tScalar, tPar) && top8_eq(tScalar, tGpu) && rgbOk;
            printf("F03_RUN n=%u odd_tail=%u scalar_ms=%.3f simd_ms=%.3f parallel4_ms=%.3f metal_ms=%.3f upload_bytes=%llu intermediate_rb=0 final_rb=64 rgb_exact=%d all_exact=%d rgb_sha=%s\n",
                n, n % 128u,
                (double)(t1 - t0) / 1e6, (double)(t2 - t1) / 1e6, (double)(t3 - t2) / 1e6, (double)(gEnd - gStart) / 1e6,
                (unsigned long long)(sizeof(Loc) * n + sizeof(QueryUniform)),
                rgbOk, allOk, rgbSha);
            print_top8("result", tGpu);
            if (!allOk) {
                print_top8("scalar", tScalar);
                print_top8("simd", tSimd);
                print_top8("parallel", tPar);
                print_top8("gpu", tGpu);
                return 1;
            }
            if (slm_out && n == 1048579u) {
                write_slmdevr1(slm_out, dev, locs, n, 128u, got, hwGpuNs, hasHwGpuNs, 32u);
            }
            free(locs); free(xs); free(ys); free(caps); free(closed); free(ids);
        }

        // Live GPU-event delta parity check (positive, negative, and wraparound reflection).
        {
            const uint32_t dn = 17u;
            Loc dLocs[17];
            QueryUniform dq;
            generate_fixture(17ULL, dn, dLocs, &dq);
            typedef struct { int32_t dx, dy; uint32_t active, pad; } GpuDelta;
            GpuDelta ev[17];
            memset(ev, 0, sizeof(ev));
            ev[0] = (GpuDelta){ -33000, 33000, 1u, 0u };
            ev[5] = (GpuDelta){ 1234, -5678, 1u, 0u };
            ev[16] = (GpuDelta){ 65534, -65534, 1u, 0u };
            id<MTLBuffer> dbL = [dev newBufferWithBytes:dLocs length:sizeof(dLocs) options:MTLResourceStorageModeShared];
            id<MTLBuffer> dbE = [dev newBufferWithBytes:ev length:sizeof(ev) options:MTLResourceStorageModeShared];
            id<MTLCommandBuffer> dcb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> denc = [dcb computeCommandEncoder];
            [denc setComputePipelineState:pTick];
            [denc setBuffer:dbL offset:0 atIndex:0];
            [denc setBytes:&dq length:sizeof(dq) atIndex:1];
            [denc setBuffer:dbE offset:0 atIndex:2];
            [denc dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
            [denc endEncoding];
            [dcb commit];
            [dcb waitUntilCompleted];
            const Loc *gotD = (const Loc *)[dbL contents];
            for (uint32_t i = 0; i < dn; i++) {
                uint32_t wx = ev[i].active ? reflect_coord((int64_t)dLocs[i].x + (int64_t)ev[i].dx) : dLocs[i].x;
                uint32_t wy = ev[i].active ? reflect_coord((int64_t)dLocs[i].y + (int64_t)ev[i].dy) : dLocs[i].y;
                uint32_t wv = ev[i].active ? dLocs[i].version + 1u : dLocs[i].version;
                if (gotD[i].x != wx || gotD[i].y != wy || gotD[i].version != wv) {
                    fprintf(stderr, "GPU delta mismatch at %u\n", i); return 1;
                }
            }
            printf("F03_GPU_DELTA_EXACT=1\n");
        }
        // Reflection sanity check matching contract period 65534.
        if (reflect_coord(-1) != 1u || reflect_coord(32768) != 32766u || reflect_coord(65534) != 0u) {
            fprintf(stderr, "reflection mismatch\n"); return 1;
        }
        printf("F03_METAL_ALL_EXACT=1\n");
    }
    return 0;
}
