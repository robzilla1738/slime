// Shared textures aren't available on Intel and AMD GPUs. Blit a private
// 2D texture to a shared buffer and read it only after the command completes.
#pragma once

#import <Metal/Metal.h>

static inline id<MTLBuffer> slime_encode_readback(id<MTLCommandBuffer> cb,
                                                 id<MTLTexture> texture) {
    NSUInteger pixel_bytes;
    switch (texture.pixelFormat) {
        case MTLPixelFormatR32Uint:
        case MTLPixelFormatR32Sint:
        case MTLPixelFormatR32Float:
        case MTLPixelFormatRGBA8Unorm:
        case MTLPixelFormatBGRA8Unorm:
            pixel_bytes = 4;
            break;
        case MTLPixelFormatRGBA32Float:
            pixel_bytes = 16;
            break;
        default:
            return nil;
    }
    NSUInteger row = texture.width * pixel_bytes;
    id<MTLBuffer> pixels = [texture.device newBufferWithLength:row * texture.height
                                                     options:MTLResourceStorageModeShared];
    if (!pixels) return nil;
    id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
    if (!blit) return nil;
    [blit copyFromTexture:texture sourceSlice:0 sourceLevel:0
             sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(texture.width, texture.height, 1)
                 toBuffer:pixels destinationOffset:0
   destinationBytesPerRow:row destinationBytesPerImage:0];
    [blit endEncoding];
    return pixels;
}
