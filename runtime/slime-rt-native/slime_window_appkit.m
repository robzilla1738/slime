/* ARC AppKit host. The C driver owns the fixed-step loop on the main thread. */
#import <AppKit/AppKit.h>
#include "slime_window.h"

@interface SlimeCanvas : NSView <NSWindowDelegate> {
@public
    SlimeWindowStats stats;
    SlimeInput input;
    NSBitmapImageRep *image;
    BOOL pendingFrame;
    NSTimeInterval nextFrame;
}
@end

static uint32_t keyID(NSEvent *event) {
    NSString *text = event.charactersIgnoringModifiers;
    if (text.length != 1) return 64;
    switch ([text characterAtIndex:0]) {
        case NSLeftArrowFunctionKey: case 'a': case 'A': return 1;
        case NSRightArrowFunctionKey: case 'd': case 'D': return 2;
        case NSUpArrowFunctionKey: case 'w': case 'W': return 4;
        case NSDownArrowFunctionKey: case 's': case 'S': return 5;
        case ' ': case 'j': case 'J': return 32;
        case 27: return 27;
        default: return 64;
    }
}

@implementation SlimeCanvas
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)windowShouldClose:(NSWindow *)sender {
    stats.close_requested = 1;
    return NO; // The driver disposes the Slime app before closing the window.
}
- (void)windowDidBecomeKey:(NSNotification *)note {
    stats.focused = 1;
    stats.focus_in_events++;
}
- (void)windowDidResignKey:(NSNotification *)note {
    stats.focused = 0;
    stats.focus_out_events++;
    slime_input_init(&input);
}
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if (event.modifierFlags & NSEventModifierFlagCommand) {
        NSString *key = event.charactersIgnoringModifiers.lowercaseString;
        if ([key isEqualToString:@"w"] || [key isEqualToString:@"q"]) {
            [self.window performClose:nil];
            return YES;
        }
    }
    return [super performKeyEquivalent:event];
}
- (void)keyDown:(NSEvent *)event {
    stats.key_presses++;
    slime_input_set_key(&input, keyID(event), 1);
}
- (void)keyUp:(NSEvent *)event {
    stats.key_releases++;
    slime_input_set_key(&input, keyID(event), 0);
}
- (void)pointer:(NSEvent *)event buttons:(uint32_t)buttons {
    NSPoint p = [self convertPoint:event.locationInWindow fromView:nil];
    slime_input_set_pointer(&input, p.x, self.bounds.size.height - p.y, buttons != 0, buttons);
    stats.pointer_events++;
}
- (void)mouseMoved:(NSEvent *)event { [self pointer:event buttons:input.pointer_buttons]; }
- (void)mouseDragged:(NSEvent *)event { [self mouseMoved:event]; }
- (void)rightMouseDragged:(NSEvent *)event { [self mouseMoved:event]; }
- (void)otherMouseDragged:(NSEvent *)event { [self mouseMoved:event]; }
- (void)mouseDown:(NSEvent *)event { [self pointer:event buttons:1]; }
- (void)rightMouseDown:(NSEvent *)event { [self pointer:event buttons:3]; }
- (void)otherMouseDown:(NSEvent *)event { [self pointer:event buttons:2]; }
- (void)mouseUp:(NSEvent *)event { [self pointer:event buttons:0]; }
- (void)rightMouseUp:(NSEvent *)event { [self mouseUp:event]; }
- (void)otherMouseUp:(NSEvent *)event { [self mouseUp:event]; }
- (void)drawRect:(NSRect)dirty {
    stats.expose_events++;
    if (!image) {
        [[NSColor blackColor] setFill];
        NSRectFill(dirty);
        return;
    }
    NSGraphicsContext.currentContext.imageInterpolation = NSImageInterpolationNone;
    if ([image drawInRect:self.bounds fromRect:NSZeroRect operation:NSCompositingOperationCopy
                 fraction:1 respectFlipped:NO hints:nil] && pendingFrame) {
        stats.frames_presented++;
        pendingFrame = NO;
    }
}
@end

const char *slime_win_backend(void) { return "appkit"; }

SlimeWindow *slime_win_open(const char *title, uint32_t width, uint32_t height) {
    if (!width || !height || width > 65535 || height > 65535 || !NSThread.isMainThread) return NULL;
    @autoreleasepool {
        [NSApplication sharedApplication];
        if (!NSScreen.mainScreen) return NULL;
        if (!NSApp.running) {
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
            [NSApp finishLaunching];
        }
        NSRect bounds = NSMakeRect(0, 0, width, height);
        NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
            NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
        NSWindow *window = [[NSWindow alloc] initWithContentRect:bounds styleMask:style
                                                        backing:NSBackingStoreBuffered defer:NO];
        SlimeCanvas *view = [[SlimeCanvas alloc] initWithFrame:bounds];
        if (!view || !window) return NULL;
        view->stats.width = width;
        view->stats.height = height;
        window.releasedWhenClosed = NO;
        window.title = title ? [NSString stringWithUTF8String:title] : @"Slime";
        window.contentView = view;
        window.delegate = view;
        window.acceptsMouseMovedEvents = YES;
        [window makeFirstResponder:view];
        [window center];
        [window makeKeyAndOrderFront:nil];
        return (__bridge_retained SlimeWindow *)window;
    }
}

void slime_win_close(SlimeWindow *win) {
    @autoreleasepool {
        NSWindow *window = (__bridge_transfer NSWindow *)win;
        window.delegate = nil;
        [window close];
    }
}

int slime_win_poll_events(SlimeWindow *win, SlimeInput *input, SlimeFrameBuffer *fb) {
    if (!win) return -1;
    @autoreleasepool {
        NSWindow *window = (__bridge NSWindow *)win;
        SlimeCanvas *view = (SlimeCanvas *)window.contentView;
        for (int i = 0; i < 256; i++) {
            NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:nil
                                               inMode:NSDefaultRunLoopMode dequeue:YES];
            if (!event) break;
            [NSApp sendEvent:event];
        }
        [NSApp updateWindows];
        if (view->stats.close_requested) return 0;
        NSSize size = view.bounds.size;
        if (size.width >= 1 && size.height >= 1 && size.width <= 65535 && size.height <= 65535) {
            uint32_t w = size.width, h = size.height;
            if (w != view->stats.width || h != view->stats.height) {
                if (fb && fb->owns_buffer) {
                    SlimeFrameBuffer replacement;
                    if (slime_fb_init(&replacement, w, h) != 0) return -1;
                    slime_fb_free(fb);
                    *fb = replacement;
                }
                view->stats.width = w;
                view->stats.height = h;
                view->stats.resize_events++;
            }
        }
        if (input) *input = view->input;
        slime_input_end_frame(&view->input);
        return 1;
    }
}

int slime_win_present(SlimeWindow *win, const SlimeFrameBuffer *fb) {
    if (!win || !fb || !fb->pixels || !fb->width || !fb->height ||
        fb->width > 65535 || fb->height > 65535) return -1;
    @autoreleasepool {
        NSWindow *window = (__bridge NSWindow *)win;
        SlimeCanvas *view = (SlimeCanvas *)window.contentView;
        // Retain a snapshot for expose, even after a resize releases the C framebuffer.
        if (view->image.pixelsWide != fb->width || view->image.pixelsHigh != fb->height) {
            view->image = [[NSBitmapImageRep alloc]
                initWithBitmapDataPlanes:NULL pixelsWide:fb->width pixelsHigh:fb->height
                bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES isPlanar:NO
                colorSpaceName:NSDeviceRGBColorSpace bitmapFormat:NSBitmapFormatAlphaNonpremultiplied
                bytesPerRow:4 * fb->width bitsPerPixel:32];
        }
        if (!view->image.bitmapData) return -1;
        memcpy(view->image.bitmapData, fb->pixels, (size_t)fb->width * fb->height * 4);
        view->pendingFrame = YES;
        [view display];
        if (view->pendingFrame && !window.miniaturized) return -1;
        NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
        if (view->nextFrame > now) [NSThread sleepForTimeInterval:view->nextFrame - now];
        view->nextFrame = MAX(view->nextFrame, now) + 1.0 / 60.0;
        return 0;
    }
}

void slime_win_get_stats(const SlimeWindow *win, SlimeWindowStats *out) {
    if (!win || !out) return;
    NSWindow *window = (__bridge NSWindow *)win;
    *out = ((SlimeCanvas *)window.contentView)->stats;
}
