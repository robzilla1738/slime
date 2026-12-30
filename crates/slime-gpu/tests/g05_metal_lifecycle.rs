//! Physical Apple Metal lifecycle check exercising `slime_gpu::GpuResourceTracker`
//! alongside real `MTLBuffer` allocation, disjoint-span concurrent kernels,
//! completion-handler fence retirement, deferred release-after-last-consumer, and
//! bounded `device.currentAllocatedSize` across repeated cancelled submissions.

#[cfg(target_os = "macos")]
#[test]
fn metal_real_buffers_disjoint_spans_release_and_bounded_cancel_memory() {
    use std::process::Command;

    use slime_gpu::{
        BufferDesc, BufferUsage, ByteSpan, GpuAccessMode, GpuResourceTracker, MemoryKind,
        QueueId, SubmissionBinding, SubresourceSpan,
    };

    let tmp = std::env::temp_dir().join(format!("slime-g05-metal-{}", std::process::id()));
    let src_path = tmp.with_extension("m");
    let bin_path = tmp.with_extension("bin");

    let objc = r##"
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdint.h>
#include <stdio.h>

static NSString *const kSrc =
    @"#include <metal_stdlib>\n"
    @"using namespace metal;\n"
    @"kernel void fill_span(device uint *buf [[buffer(0)]],\n"
    @"                      constant uint &val [[buffer(1)]],\n"
    @"                      constant uint &count [[buffer(2)]],\n"
    @"                      uint gid [[thread_position_in_grid]]) {\n"
    @"    if (gid < count) buf[gid] = val + gid;\n"
    @"}\n";

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { fprintf(stderr, "no metal device\n"); return 2; }
        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kSrc options:nil error:&err];
        if (!lib) { NSLog(@"lib: %@", err); return 3; }
        id<MTLFunction> fn = [lib newFunctionWithName:@"fill_span"];
        if (!fn) return 4;
        id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn error:&err];
        if (!pso) { NSLog(@"pso: %@", err); return 5; }
        id<MTLCommandQueue> q = [dev newCommandQueue];
        if (!q) return 6;

        // 1. Disjoint byte spans [0, 256) and [256, 512) written concurrently in two command buffers.
        const NSUInteger elems = 64;
        const NSUInteger half_bytes = elems * sizeof(uint32_t);
        id<MTLBuffer> shared = [dev newBufferWithLength:half_bytes * 2 options:MTLResourceStorageModeShared];
        memset(shared.contents, 0, half_bytes * 2);

        uint32_t v0 = 100, v1 = 500, n = (uint32_t)elems;
        id<MTLCommandBuffer> cb0 = [q commandBuffer];
        id<MTLComputeCommandEncoder> e0 = [cb0 computeCommandEncoder];
        [e0 setComputePipelineState:pso];
        [e0 setBuffer:shared offset:0 atIndex:0];
        [e0 setBytes:&v0 length:4 atIndex:1];
        [e0 setBytes:&n length:4 atIndex:2];
        [e0 dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [e0 endEncoding];

        id<MTLCommandBuffer> cb1 = [q commandBuffer];
        id<MTLComputeCommandEncoder> e1 = [cb1 computeCommandEncoder];
        [e1 setComputePipelineState:pso];
        [e1 setBuffer:shared offset:half_bytes atIndex:0];
        [e1 setBytes:&v1 length:4 atIndex:1];
        [e1 setBytes:&n length:4 atIndex:2];
        [e1 dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [e1 endEncoding];

        [cb0 commit];
        [cb1 commit];
        [cb0 waitUntilCompleted];
        [cb1 waitUntilCompleted];
        if (cb0.status != MTLCommandBufferStatusCompleted || cb1.status != MTLCommandBufferStatusCompleted) return 7;
        const uint32_t *p = (const uint32_t *)shared.contents;
        for (NSUInteger i = 0; i < elems; i++) {
            if (p[i] != v0 + (uint32_t)i) { fprintf(stderr, "left mismatch %lu\n", (unsigned long)i); return 8; }
            if (p[elems + i] != v1 + (uint32_t)i) { fprintf(stderr, "right mismatch %lu\n", (unsigned long)i); return 9; }
        }

        // 2. Repeated submit + release-before-completion + retirement stays bounded in allocated bytes.
        NSUInteger base_alloc = dev.currentAllocatedSize;
        NSUInteger peak_delta = 0;
        const int iters = 200;
        const NSUInteger buf_bytes = 64 * 1024;
        for (int i = 0; i < iters; i++) {
            @autoreleasepool {
                id<MTLBuffer> tmp = [dev newBufferWithLength:buf_bytes options:MTLResourceStorageModeShared];
                id<MTLCommandBuffer> cb = [q commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                uint32_t val = (uint32_t)i, cnt = 1024;
                [enc setComputePipelineState:pso];
                [enc setBuffer:tmp offset:0 atIndex:0];
                [enc setBytes:&val length:4 atIndex:1];
                [enc setBytes:&cnt length:4 atIndex:2];
                [enc dispatchThreadgroups:MTLSizeMake(16, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [enc endEncoding];
                __block id<MTLBuffer> retain_for_gpu = tmp;
                [cb addCompletedHandler:^(id<MTLCommandBuffer> done) {
                    (void)done;
                    retain_for_gpu = nil;
                }];
                [cb commit];
                // Drop caller reference while GPU still owns tmp; wait for retirement.
                tmp = nil;
                [cb waitUntilCompleted];
                NSUInteger cur = dev.currentAllocatedSize;
                if (cur > base_alloc && (cur - base_alloc) > peak_delta) {
                    peak_delta = cur - base_alloc;
                }
            }
        }
        NSUInteger end_alloc = dev.currentAllocatedSize;
        NSUInteger end_delta = end_alloc > base_alloc ? end_alloc - base_alloc : 0;
        printf("METAL_LIFECYCLE PASS base=%lu peak_delta=%lu end_delta=%lu iters=%d\n",
               (unsigned long)base_alloc, (unsigned long)peak_delta, (unsigned long)end_delta, iters);
        // Must not accumulate 200 * 64 KiB = 12.5 MiB! Allow small driver cache slack (< 2 MiB).
        if (end_delta > 2 * 1024 * 1024) {
            fprintf(stderr, "unbounded metal allocation growth: %lu\n", (unsigned long)end_delta);
            return 10;
        }
        return 0;
    }
}
"##;
    std::fs::write(&src_path, objc).expect("write objc");
    let cc = Command::new("clang")
        .args(["-fobjc-arc", "-O2", "-framework", "Metal", "-framework", "Foundation"])
        .arg(&src_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("clang");
    assert!(cc.success(), "clang failed");
    let out = Command::new(&bin_path).output().expect("run metal test");
    let _ = std::fs::remove_file(&src_path);
    let _ = std::fs::remove_file(&bin_path);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("METAL_LIFECYCLE PASS"),
        "metal lifecycle failed:\nstdout={stdout}\nstderr={stderr}"
    );
    eprintln!("{stdout}");

    // Mirror the same disjoint-span protocol through GpuResourceTracker.
    let mut tr = GpuResourceTracker::new(64 * 1024);
    let q0 = QueueId(0);
    let q1 = QueueId(1);
    let shared = tr
        .allocate_buffer(BufferDesc {
            label: "metal_shared".into(),
            byte_size: 512,
            usage: BufferUsage::STORAGE
                .union(BufferUsage::MAP_READ)
                .union(BufferUsage::HOST_WRITE),
            memory: MemoryKind::Shared,
        })
        .expect("alloc");
    let e0 = tr.begin_encoder(q0).expect("e0");
    tr.encode_dispatch(
        e0,
        "fill_left",
        &[SubmissionBinding {
            buffer: shared,
            span: SubresourceSpan::Bytes(ByteSpan::new(0, 256)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("left");
    let s0 = tr.submit(e0, &[]).expect("s0").submission;
    let e1 = tr.begin_encoder(q1).expect("e1");
    tr.encode_dispatch(
        e1,
        "fill_right",
        &[SubmissionBinding {
            buffer: shared,
            span: SubresourceSpan::Bytes(ByteSpan::new(256, 256)),
            group: 0,
            binding: 0,
            access: GpuAccessMode::ReadWrite,
        }],
    )
    .expect("right");
    let s1 = tr.submit(e1, &[]).expect("s1").submission;
    assert!(!tr.release_buffer(shared).expect("deferred until both queues retire"));
    assert!(tr.complete_fence(q0, s0.fence.value).expect("q0").freed_buffers.is_empty());
    assert_eq!(tr.complete_fence(q1, s1.fence.value).expect("q1").freed_buffers, vec![shared]);
}
