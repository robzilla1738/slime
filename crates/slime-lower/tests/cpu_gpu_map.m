// Read two input buffers followed by Metal source. Return the raw output and tail.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 10) return 1;
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device) return 2;
        NSError *error = nil;
        NSData *data = [[NSFileHandle fileHandleWithStandardInput] readDataToEndOfFile];
        const NSUInteger first = strtoul(argv[6], NULL, 10);
        const NSUInteger second = strtoul(argv[7], NULL, 10);
        const uint32_t count = (uint32_t)strtoul(argv[8], NULL, 10);
        const NSUInteger stride = strtoul(argv[9], NULL, 10);
        const NSUInteger groups = (count + 63) / 64;
        const NSUInteger bytes = groups * 64 * stride;
        if (!first || !second || !bytes || first >= data.length || second >= data.length - first) return 1;
        const uint8_t *input = data.bytes;
        NSString *source = [[NSString alloc] initWithBytes:input + first + second
            length:data.length - first - second encoding:NSUTF8StringEncoding];
        id<MTLLibrary> library = [device newLibraryWithSource:source options:nil error:&error];
        if (!library) { NSLog(@"%@", error); return 3; }
        id<MTLFunction> kernel = [library newFunctionWithName:[NSString stringWithUTF8String:argv[1]]];
        if (!kernel) return 4;
        id<MTLComputePipelineState> pipeline = [device newComputePipelineStateWithFunction:kernel error:&error];
        if (!pipeline) { NSLog(@"%@", error); return 5; }

        id<MTLBuffer> a = [device newBufferWithBytes:input length:first options:MTLResourceStorageModeShared];
        id<MTLBuffer> b = [device newBufferWithBytes:input + first length:second options:MTLResourceStorageModeShared];
        id<MTLBuffer> output = [device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        if (!a || !b || !output) return 6;
        memset(output.contents, 0xA5, bytes);
        id<MTLCommandQueue> queue = [device newCommandQueue];
        id<MTLCommandBuffer> command = [queue commandBuffer];
        id<MTLComputeCommandEncoder> encoder = [command computeCommandEncoder];
        [encoder setComputePipelineState:pipeline];
        [encoder setBuffer:a offset:0 atIndex:atoi(argv[2])];
        [encoder setBuffer:b offset:0 atIndex:atoi(argv[3])];
        [encoder setBuffer:output offset:0 atIndex:atoi(argv[4])];
        [encoder setBytes:&count length:sizeof(count) atIndex:atoi(argv[5])];
        [encoder dispatchThreadgroups:MTLSizeMake(groups,1,1) threadsPerThreadgroup:MTLSizeMake(64,1,1)];
        [encoder endEncoding];
        [command commit];
        [command waitUntilCompleted];
        if (command.status != MTLCommandBufferStatusCompleted) { NSLog(@"%@", command.error); return 7; }
        return fwrite(output.contents, 1, bytes, stdout) == bytes ? 0 : 8;
    }
}
