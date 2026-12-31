// Exercise the real Metal compiler independently of family declarations.
#define main slime_gpu_driver_entry
#include "../../../../runtime/slime-rt-gpu/slime_gpu_metal.m"
#undef main

@interface FamilyBlindDevice : NSObject
@property(strong) id<MTLDevice> hardware;
@property unsigned attempts;
@property bool denyMatrix;
@property bool denyAll;
@property bool denyPipeline;
@end

@implementation FamilyBlindDevice
- (BOOL)supportsFamily:(MTLGPUFamily)family {
    (void)family;
    return NO;
}
- (id)forwardingTargetForSelector:(SEL)selector {
    (void)selector;
    return self.hardware;
}
- (id<MTLLibrary>)newLibraryWithSource:(NSString *)source
                              options:(MTLCompileOptions *)options
                                error:(NSError **)error {
    self.attempts++;
    if (self.denyAll || (self.denyMatrix && [source containsString:@"simdgroup_multiply_accumulate"])) {
        return nil;
    }
    return [self.hardware newLibraryWithSource:source options:options error:error];
}
- (id<MTLComputePipelineState>)newComputePipelineStateWithFunction:(id<MTLFunction>)function
                                                            error:(NSError **)error {
    if (self.denyPipeline) return nil;
    return [self.hardware newComputePipelineStateWithFunction:function error:error];
}
@end

int main(void) {
    @autoreleasepool {
        FamilyBlindDevice *device = [FamilyBlindDevice new];
        device.hardware = MTLCreateSystemDefaultDevice();
        if (!device.hardware) return 2;
        printf("apple7=%d\n", [device.hardware supportsFamily:MTLGPUFamilyApple7]);
        g_dev = (id<MTLDevice>)device;
        handle_probe();
        device.denyMatrix = true;
        handle_probe();
        device.denyAll = true;
        handle_probe();
        device.denyAll = false;
        device.denyMatrix = false;
        device.denyPipeline = true;
        handle_probe();
        printf("attempted=%d\n", device.attempts > 0);
        return 0;
    }
}
