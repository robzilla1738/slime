// Exercise both non-Apple paths without requiring either feature on this Mac.
#define main metal_runtime_main
#import "../../../../runtime/slime-rt-gpu/slime_gpu_metal.m"
#undef main

typedef enum { Supported, SourceRejected, PipelineRejected } Capability;

@interface ProbeDevice : NSObject
@property Capability subgroup, matrix, current;
@property NSUInteger threadExecutionWidth;
@end

@implementation ProbeDevice
- (BOOL)supportsFamily:(MTLGPUFamily)family { (void)family; return NO; }
- (NSString *)name { return @"Review GPU"; }
- (BOOL)hasUnifiedMemory { return NO; }
- (NSUInteger)maxBufferLength { return 900000; }
- (NSUInteger)maxThreadgroupMemoryLength { return 8192; }
- (MTLSize)maxThreadsPerThreadgroup { return MTLSizeMake(256, 128, 64); }
- (id)newLibraryWithSource:(NSString *)source options:(id)options error:(NSError **)error {
    (void)options;
    (void)error;
    BOOL matrix = [source containsString:@"simdgroup_multiply_accumulate"];
    self.current = matrix ? self.matrix : self.subgroup;
    self.threadExecutionWidth = matrix ? 32 : 64;
    return self.current == SourceRejected ? nil : self;
}
- (id)newFunctionWithName:(NSString *)name { return name.length ? self : nil; }
- (id)newComputePipelineStateWithFunction:(id)fn error:(NSError **)error {
    (void)error;
    return fn && self.current != PipelineRejected ? self : nil;
}
@end

int main(void) {
    @autoreleasepool {
        ProbeDevice *gpu = [ProbeDevice new];
        g_dev = (id<MTLDevice>)gpu;
        for (int s = Supported; s <= PipelineRejected; ++s) {
            for (int m = Supported; m <= PipelineRejected; ++m) {
                gpu.subgroup = s;
                gpu.matrix = m;
                handle_probe();
            }
        }
    }
}
