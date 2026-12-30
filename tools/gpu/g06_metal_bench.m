/*
 * Paired 30-block Apple Metal 4 benchmark comparing Slime-emitted MSL kernels
 * (`scan_local`, `add_block_sums`, `radix_hist`, `radix_scatter`) against
 * hand-tuned native Metal 4 kernels on the same physical GPU for N = 1,048,576 u32s.
 *
 * Build & run:
 *   xcrun clang -O2 -fobjc-arc -framework Foundation -framework Metal \
 *     tools/gpu/g06_metal_bench.m -o target/g06_metal_bench
 *   ./target/g06_metal_bench target/g06-fixtures
 */

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const uint32_t N_ELEMS = 1u << 20; // 1,048,576 u32s (4 MiB)
enum { WARMUP = 5, TRIALS = 30 };

static NSString *kNativeScanMSL = @
"#include <metal_stdlib>\n"
"#include <simd/simd.h>\n"
"using namespace metal;\n"
"struct Cfg { uint n; uint p0; uint p1; uint p2; };\n"
"kernel void native_scan_local(\n"
"    device const uint4* inp [[buffer(0)]],\n"
"    device uint4* out [[buffer(1)]],\n"
"    device uint* block_sums [[buffer(2)]],\n"
"    constant Cfg& cfg [[buffer(3)]],\n"
"    uint li [[thread_position_in_threadgroup]],\n"
"    uint wg [[threadgroup_position_in_grid]],\n"
"    uint gi [[thread_position_in_grid]],\n"
"    uint lane [[thread_index_in_simdgroup]],\n"
"    uint sg [[simdgroup_index_in_threadgroup]]\n"
") {\n"
"    threadgroup uint sg_sums[8];\n"
"    uint4 v = (gi * 4u < cfg.n) ? inp[gi] : uint4(0u);\n"
"    uint s0 = v.x, s1 = s0 + v.y, s2 = s1 + v.z, s3 = s2 + v.w;\n"
"    uint sg_inc = simd_prefix_inclusive_sum(s3);\n"
"    uint sg_exc = sg_inc - s3;\n"
"    if (lane == 31u) sg_sums[sg] = sg_inc;\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    if (sg == 0u) {\n"
"        uint x = (lane < 8u) ? sg_sums[lane] : 0u;\n"
"        uint ps = simd_prefix_inclusive_sum(x);\n"
"        if (lane < 8u) sg_sums[lane] = ps;\n"
"    }\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    uint off = (sg > 0u ? sg_sums[sg - 1u] : 0u) + sg_exc;\n"
"    if (gi * 4u < cfg.n) out[gi] = uint4(off + s0, off + s1, off + s2, off + s3);\n"
"    if (li == 255u) block_sums[wg] = sg_sums[7];\n"
"}\n"
"kernel void native_add_blocks(\n"
"    device uint4* out [[buffer(0)]],\n"
"    device const uint* block_sums [[buffer(1)]],\n"
"    constant Cfg& cfg [[buffer(2)]],\n"
"    uint wg [[threadgroup_position_in_grid]],\n"
"    uint gi [[thread_position_in_grid]]\n"
") {\n"
"    if (wg > 0u && gi * 4u < cfg.n) { out[gi] += block_sums[wg - 1u]; }\n"
"}\n";

static NSString *kNativeRadixMSL = @
"#include <metal_stdlib>\n"
"#include <simd/simd.h>\n"
"using namespace metal;\n"
"struct Cfg { uint n; uint shift; uint num_wgs; uint p0; };\n"
"kernel void native_radix_hist(\n"
"    device const uint* inp [[buffer(0)]],\n"
"    device uint* hist [[buffer(1)]],\n"
"    constant Cfg& cfg [[buffer(2)]],\n"
"    uint li [[thread_position_in_threadgroup]],\n"
"    uint wg [[threadgroup_position_in_grid]]\n"
") {\n"
"    threadgroup atomic_uint wg_hist[16];\n"
"    if (li < 16u) atomic_store_explicit(&wg_hist[li], 0u, memory_order_relaxed);\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    uint base = wg * 4096u;\n"
"    for (uint t = 0u; t < 16u; t++) {\n"
"        uint idx = base + t * 256u + li;\n"
"        uint d = (inp[idx] >> cfg.shift) & 15u;\n"
"        atomic_fetch_add_explicit(&wg_hist[d], 1u, memory_order_relaxed);\n"
"    }\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    if (li < 16u) hist[li * cfg.num_wgs + wg] = atomic_load_explicit(&wg_hist[li], memory_order_relaxed);\n"
"}\n"
"kernel void native_radix_scatter(\n"
"    device const uint* inp [[buffer(0)]],\n"
"    device const uint* hist [[buffer(1)]],\n"
"    device const uint* scanned [[buffer(2)]],\n"
"    device uint* out [[buffer(3)]],\n"
"    constant Cfg& cfg [[buffer(4)]],\n"
"    uint li [[thread_position_in_threadgroup]],\n"
"    uint wg [[threadgroup_position_in_grid]],\n"
"    uint lane [[thread_index_in_simdgroup]],\n"
"    uint sg [[simdgroup_index_in_threadgroup]]\n"
") {\n"
"    threadgroup uint wg_off[16];\n"
"    threadgroup uint sg_hist[128];\n"
"    if (li < 16u) {\n"
"        uint h = li * cfg.num_wgs + wg;\n"
"        wg_off[li] = scanned[h] - hist[h];\n"
"    }\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    uint base = wg * 4096u;\n"
"    uint lt_mask = (1u << lane) - 1u;\n"
"    for (uint t = 0u; t < 16u; t++) {\n"
"        uint idx = base + t * 256u + li;\n"
"        uint k = inp[idx];\n"
"        uint d = (k >> cfg.shift) & 15u;\n"
"        if (lane < 16u) sg_hist[sg * 16u + lane] = 0u;\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"        uint b0 = (uint)(uint64_t)simd_ballot((d & 1u) != 0u);\n"
"        uint b1 = (uint)(uint64_t)simd_ballot((d & 2u) != 0u);\n"
"        uint b2 = (uint)(uint64_t)simd_ballot((d & 4u) != 0u);\n"
"        uint b3 = (uint)(uint64_t)simd_ballot((d & 8u) != 0u);\n"
"        uint mm = ((d & 1u) ? b0 : ~b0) & ((d & 2u) ? b1 : ~b1) & ((d & 4u) ? b2 : ~b2) & ((d & 8u) ? b3 : ~b3);\n"
"        uint r = popcount(mm & lt_mask);\n"
"        uint c = popcount(mm);\n"
"        if (r == 0u) sg_hist[sg * 16u + d] = c;\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"        uint pref = 0u;\n"
"        for (uint s = 0u; s < sg; s++) pref += sg_hist[s * 16u + d];\n"
"        out[wg_off[d] + pref + r] = k;\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"        if (li < 16u) {\n"
"            uint tot = 0u;\n"
"            for (uint s = 0u; s < 8u; s++) tot += sg_hist[s * 16u + li];\n"
"            wg_off[li] += tot;\n"
"        }\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    }\n"
"}\n";

typedef struct {
    __strong id<MTLComputePipelineState> pso;
    uint32_t tg_count;
    uint32_t tg_indices[8];
    NSUInteger tg_sizes[8];
} BenchPipe;

static void bind_tg(id<MTLComputeCommandEncoder> enc, const BenchPipe *bp) {
    for (uint32_t i = 0; i < bp->tg_count; i++) {
        [enc setThreadgroupMemoryLength:bp->tg_sizes[i] atIndex:bp->tg_indices[i]];
    }
}

static BenchPipe make_pipe(id<MTLDevice> dev, NSString *src, NSString *entry, const char *label) {
    NSError *err = nil;
    id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
    if (!lib) { fprintf(stderr, "compile failed %s: %s\n", label, err.localizedDescription.UTF8String); exit(2); }
    id<MTLFunction> fn = [lib newFunctionWithName:entry];
    if (!fn) { fprintf(stderr, "entry %s not found\n", entry.UTF8String); exit(2); }
    MTLComputePipelineReflection *refl = nil;
    id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn
                                                                       options:MTLPipelineOptionBindingInfo
                                                                    reflection:&refl
                                                                         error:&err];
    if (!pso) { fprintf(stderr, "pso failed %s: %s\n", entry.UTF8String, err.localizedDescription.UTF8String); exit(2); }
    BenchPipe bp;
    bp.pso = pso;
    bp.tg_count = 0;
    if (refl) {
        for (id<MTLBinding> b in refl.bindings) {
            if (b.type == MTLBindingTypeThreadgroupMemory && bp.tg_count < 8) {
                id<MTLThreadgroupBinding> tb = (id<MTLThreadgroupBinding>)b;
                NSUInteger align = tb.threadgroupMemoryAlignment > 0 ? tb.threadgroupMemoryAlignment : 16;
                NSUInteger sz = tb.threadgroupMemoryDataSize > 16 ? tb.threadgroupMemoryDataSize : 16;
                sz = ((sz + align - 1) / align) * align;
                uint32_t idx = bp.tg_count++;
                bp.tg_indices[idx] = (uint32_t)tb.index;
                bp.tg_sizes[idx] = sz;
            }
        }
    }
    return bp;
}

static BenchPipe compile_file(id<MTLDevice> dev, NSString *path, NSString *entry) {
    NSError *err = nil;
    NSString *src = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:&err];
    if (!src) { fprintf(stderr, "missing %s\n", path.UTF8String); exit(2); }
    return make_pipe(dev, src, entry, path.UTF8String);
}

static BenchPipe compile_src(id<MTLDevice> dev, NSString *src, NSString *entry) {
    return make_pipe(dev, src, entry, entry.UTF8String);
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static double median(double *vals, int n) {
    qsort(vals, (size_t)n, sizeof(double), cmp_double);
    return vals[n / 2];
}

static int cmp_u32(const void *a, const void *b) {
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

static double run_scan_once(
    id<MTLCommandQueue> q,
    const BenchPipe *scan_p,
    const BenchPipe *add_p,
    id<MTLBuffer> inp, id<MTLBuffer> out,
    id<MTLBuffer> bs, id<MTLBuffer> bs_scan, id<MTLBuffer> bs_dummy,
    id<MTLBuffer> cfg_n, id<MTLBuffer> cfg_b, id<MTLBuffer> sizes_buf,
    uint32_t num_wgs
) {
    id<MTLCommandBuffer> cb = [q commandBuffer];
    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
    MTLSize tpg = MTLSizeMake(256, 1, 1);

    [enc setComputePipelineState:scan_p->pso];
    bind_tg(enc, scan_p);
    [enc setBuffer:inp offset:0 atIndex:0];
    [enc setBuffer:out offset:0 atIndex:1];
    [enc setBuffer:bs offset:0 atIndex:2];
    [enc setBuffer:cfg_n offset:0 atIndex:3];
    [enc setBuffer:sizes_buf offset:0 atIndex:30];
    [enc dispatchThreadgroups:MTLSizeMake(num_wgs, 1, 1) threadsPerThreadgroup:tpg];

    [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
    [enc setBuffer:bs offset:0 atIndex:0];
    [enc setBuffer:bs_scan offset:0 atIndex:1];
    [enc setBuffer:bs_dummy offset:0 atIndex:2];
    [enc setBuffer:cfg_b offset:0 atIndex:3];
    [enc dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:tpg];

    [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
    [enc setComputePipelineState:add_p->pso];
    bind_tg(enc, add_p);
    [enc setBuffer:out offset:0 atIndex:0];
    [enc setBuffer:bs_scan offset:0 atIndex:1];
    [enc setBuffer:cfg_n offset:0 atIndex:2];
    [enc dispatchThreadgroups:MTLSizeMake(num_wgs, 1, 1) threadsPerThreadgroup:tpg];

    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    return (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
}

static double run_radix_once(
    id<MTLCommandQueue> q,
    const BenchPipe *hist_p,
    const BenchPipe *scan_p,
    const BenchPipe *add_p,
    const BenchPipe *scat_p,
    id<MTLBuffer> ping, id<MTLBuffer> pong,
    id<MTLBuffer> hist, id<MTLBuffer> hscan,
    id<MTLBuffer> hbs, id<MTLBuffer> hbs_scan, id<MTLBuffer> hbs_dummy,
    id<MTLBuffer> __strong rcfgs[8], id<MTLBuffer> hcfg, id<MTLBuffer> hbcfg,
    id<MTLBuffer> sizes_buf,
    uint32_t rwgs, uint32_t h_wgs
) {
    id<MTLCommandBuffer> cb = [q commandBuffer];
    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
    MTLSize tpg = MTLSizeMake(256, 1, 1);
    id<MTLBuffer> src = ping, dst = pong;
    for (int pass = 0; pass < 8; pass++) {
        [enc setComputePipelineState:hist_p->pso];
        bind_tg(enc, hist_p);
        [enc setBuffer:src offset:0 atIndex:0];
        [enc setBuffer:hist offset:0 atIndex:1];
        [enc setBuffer:rcfgs[pass] offset:0 atIndex:2];
        [enc setBuffer:sizes_buf offset:0 atIndex:30];
        [enc dispatchThreadgroups:MTLSizeMake(rwgs, 1, 1) threadsPerThreadgroup:tpg];

        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        [enc setComputePipelineState:scan_p->pso];
        bind_tg(enc, scan_p);
        [enc setBuffer:hist offset:0 atIndex:0];
        [enc setBuffer:hscan offset:0 atIndex:1];
        [enc setBuffer:hbs offset:0 atIndex:2];
        [enc setBuffer:hcfg offset:0 atIndex:3];
        [enc dispatchThreadgroups:MTLSizeMake(h_wgs, 1, 1) threadsPerThreadgroup:tpg];

        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        [enc setBuffer:hbs offset:0 atIndex:0];
        [enc setBuffer:hbs_scan offset:0 atIndex:1];
        [enc setBuffer:hbs_dummy offset:0 atIndex:2];
        [enc setBuffer:hbcfg offset:0 atIndex:3];
        [enc dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:tpg];

        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        [enc setComputePipelineState:add_p->pso];
        bind_tg(enc, add_p);
        [enc setBuffer:hscan offset:0 atIndex:0];
        [enc setBuffer:hbs_scan offset:0 atIndex:1];
        [enc setBuffer:hcfg offset:0 atIndex:2];
        [enc dispatchThreadgroups:MTLSizeMake(h_wgs, 1, 1) threadsPerThreadgroup:tpg];

        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        [enc setComputePipelineState:scat_p->pso];
        bind_tg(enc, scat_p);
        [enc setBuffer:src offset:0 atIndex:0];
        [enc setBuffer:hist offset:0 atIndex:1];
        [enc setBuffer:hscan offset:0 atIndex:2];
        [enc setBuffer:dst offset:0 atIndex:3];
        [enc setBuffer:rcfgs[pass] offset:0 atIndex:4];
        [enc dispatchThreadgroups:MTLSizeMake(rwgs, 1, 1) threadsPerThreadgroup:tpg];

        [enc memoryBarrierWithScope:MTLBarrierScopeBuffers];
        id<MTLBuffer> tmp = src; src = dst; dst = tmp;
    }
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    return (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        const char *fx_dir = (argc > 1) ? argv[1] : "target/g06-fixtures";
        NSString *fx = [NSString stringWithUTF8String:fx_dir];
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { fprintf(stderr, "no Metal device\n"); return 2; }
        id<MTLCommandQueue> q = [dev newCommandQueue];

        BenchPipe sl_scan = compile_file(dev, [fx stringByAppendingPathComponent:@"scan_local.msl"], @"scan_local");
        BenchPipe sl_add = compile_file(dev, [fx stringByAppendingPathComponent:@"add_block_sums.msl"], @"add_block_sums");
        BenchPipe sl_hist = compile_file(dev, [fx stringByAppendingPathComponent:@"radix_hist.msl"], @"radix_hist");
        BenchPipe sl_scat = compile_file(dev, [fx stringByAppendingPathComponent:@"radix_scatter.msl"], @"radix_scatter");

        BenchPipe nat_scan = compile_src(dev, kNativeScanMSL, @"native_scan_local");
        BenchPipe nat_add = compile_src(dev, kNativeScanMSL, @"native_add_blocks");
        BenchPipe nat_hist = compile_src(dev, kNativeRadixMSL, @"native_radix_hist");
        BenchPipe nat_scat = compile_src(dev, kNativeRadixMSL, @"native_radix_scatter");

        size_t nbytes = (size_t)N_ELEMS * sizeof(uint32_t);
        uint32_t scan_wgs = N_ELEMS / 1024u;
        uint32_t rwgs = N_ELEMS / 4096u;
        uint32_t hlen = 16u * rwgs; // 4096
        uint32_t h_wgs = hlen / 1024u; // 4

        id<MTLBuffer> inp = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> out_sl = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> out_nat = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> bs = [dev newBufferWithLength:scan_wgs * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bs_scan = [dev newBufferWithLength:scan_wgs * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bs_dummy = [dev newBufferWithLength:16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> cfg_n = [dev newBufferWithLength:16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> cfg_b = [dev newBufferWithLength:16 options:MTLResourceStorageModeShared];
        uint32_t sizes[30];
        for (int i = 0; i < 30; i++) sizes[i] = (uint32_t)nbytes;
        id<MTLBuffer> sizes_buf = [dev newBufferWithBytes:sizes length:sizeof(sizes) options:MTLResourceStorageModeShared];

        uint32_t *pin = (uint32_t *)inp.contents;
        uint32_t *exp_scan = (uint32_t *)malloc(nbytes);
        uint32_t *exp_sort = (uint32_t *)malloc(nbytes);
        uint32_t acc = 0;
        for (uint32_t i = 0; i < N_ELEMS; i++) {
            uint32_t v = (i * 2654435761u) ^ (i >> 3);
            pin[i] = (v & 7u) + 1u;
            acc += pin[i];
            exp_scan[i] = acc;
            exp_sort[i] = v;
        }
        qsort(exp_sort, N_ELEMS, sizeof(uint32_t), cmp_u32);
        ((uint32_t *)cfg_n.contents)[0] = N_ELEMS;
        ((uint32_t *)cfg_b.contents)[0] = scan_wgs;

        for (int i = 0; i < WARMUP; i++) {
            run_scan_once(q, &sl_scan, &sl_add, inp, out_sl, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
            run_scan_once(q, &nat_scan, &nat_add, inp, out_nat, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
        }
        if (memcmp(out_sl.contents, exp_scan, nbytes) != 0) {
            fprintf(stderr, "FAIL: Slime scan_local mismatch on 1M elements\n"); return 1;
        }
        if (memcmp(out_nat.contents, exp_scan, nbytes) != 0) {
            fprintf(stderr, "FAIL: Native scan mismatch on 1M elements\n"); return 1;
        }

        double scan_sl[TRIALS], scan_nat[TRIALS];
        for (int t = 0; t < TRIALS; t++) {
            if ((t & 1) == 0) {
                scan_sl[t] = run_scan_once(q, &sl_scan, &sl_add, inp, out_sl, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
                scan_nat[t] = run_scan_once(q, &nat_scan, &nat_add, inp, out_nat, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
            } else {
                scan_nat[t] = run_scan_once(q, &nat_scan, &nat_add, inp, out_nat, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
                scan_sl[t] = run_scan_once(q, &sl_scan, &sl_add, inp, out_sl, bs, bs_scan, bs_dummy, cfg_n, cfg_b, sizes_buf, scan_wgs);
            }
        }
        double scan_sl_med = median(scan_sl, TRIALS);
        double scan_nat_med = median(scan_nat, TRIALS);
        double scan_ratio = scan_nat_med / scan_sl_med;

        // Radix sort setup (same 1M pseudo-random u32 keys).
        id<MTLBuffer> r_init = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        uint32_t *ri = (uint32_t *)r_init.contents;
        for (uint32_t i = 0; i < N_ELEMS; i++) ri[i] = (i * 2654435761u) ^ (i >> 3);

        id<MTLBuffer> ping = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> pong = [dev newBufferWithLength:nbytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> hist = [dev newBufferWithLength:hlen * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> hscan = [dev newBufferWithLength:hlen * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> hbs = [dev newBufferWithLength:h_wgs * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> hbs_scan = [dev newBufferWithLength:h_wgs * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> hbs_dummy = [dev newBufferWithLength:16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> rcfgs[8];
        for (uint32_t p = 0; p < 8; p++) {
            uint32_t c[4] = { N_ELEMS, p * 4u, rwgs, 0u };
            rcfgs[p] = [dev newBufferWithBytes:c length:16 options:MTLResourceStorageModeShared];
        }
        uint32_t hc[4] = { hlen, 0u, 0u, 0u };
        uint32_t hbc[4] = { h_wgs, 0u, 0u, 0u };
        id<MTLBuffer> hcfg = [dev newBufferWithBytes:hc length:16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> hbcfg = [dev newBufferWithBytes:hbc length:16 options:MTLResourceStorageModeShared];


        for (int i = 0; i < WARMUP; i++) {
            memcpy(ping.contents, r_init.contents, nbytes);
            run_radix_once(q, &sl_hist, &sl_scan, &sl_add, &sl_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
            memcpy(ping.contents, r_init.contents, nbytes);
            run_radix_once(q, &nat_hist, &nat_scan, &nat_add, &nat_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
        }
        memcpy(ping.contents, r_init.contents, nbytes);
        run_radix_once(q, &sl_hist, &sl_scan, &sl_add, &sl_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
        if (memcmp(ping.contents, exp_sort, nbytes) != 0) {
            fprintf(stderr, "FAIL: Slime radix sort mismatch on 1M elements\n"); return 1;
        }
        memcpy(ping.contents, r_init.contents, nbytes);
        run_radix_once(q, &nat_hist, &nat_scan, &nat_add, &nat_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
        if (memcmp(ping.contents, exp_sort, nbytes) != 0) {
            fprintf(stderr, "FAIL: Native radix sort mismatch on 1M elements\n"); return 1;
        }

        double sort_sl[TRIALS], sort_nat[TRIALS];
        for (int t = 0; t < TRIALS; t++) {
            if ((t & 1) == 0) {
                memcpy(ping.contents, r_init.contents, nbytes);
                sort_sl[t] = run_radix_once(q, &sl_hist, &sl_scan, &sl_add, &sl_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
                memcpy(ping.contents, r_init.contents, nbytes);
                sort_nat[t] = run_radix_once(q, &nat_hist, &nat_scan, &nat_add, &nat_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
            } else {
                memcpy(ping.contents, r_init.contents, nbytes);
                sort_nat[t] = run_radix_once(q, &nat_hist, &nat_scan, &nat_add, &nat_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
                memcpy(ping.contents, r_init.contents, nbytes);
                sort_sl[t] = run_radix_once(q, &sl_hist, &sl_scan, &sl_add, &sl_scat, ping, pong, hist, hscan, hbs, hbs_scan, hbs_dummy, rcfgs, hcfg, hbcfg, sizes_buf, rwgs, h_wgs);
            }
        }
        double sort_sl_med = median(sort_sl, TRIALS);
        double sort_nat_med = median(sort_nat, TRIALS);
        double sort_ratio = sort_nat_med / sort_sl_med;

        printf("{\"device\":\"%s\",\"n\":%u,\"trials\":%d,"
               "\"prefix_sum\":{\"slime_ms\":%.4f,\"native_ms\":%.4f,\"ratio\":%.4f,\"slime_ge_85pct\":%s},"
               "\"radix_sort\":{\"slime_ms\":%.4f,\"native_ms\":%.4f,\"ratio\":%.4f,\"slime_ge_85pct\":%s}}\n",
               dev.name.UTF8String, N_ELEMS, TRIALS,
               scan_sl_med, scan_nat_med, scan_ratio, scan_ratio >= 0.85 ? "true" : "false",
               sort_sl_med, sort_nat_med, sort_ratio, sort_ratio >= 0.85 ? "true" : "false");

        free(exp_scan);
        free(exp_sort);
        return (scan_ratio >= 0.85 && sort_ratio >= 0.85) ? 0 : 1;
    }
}
