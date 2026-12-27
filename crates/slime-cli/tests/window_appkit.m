#import <AppKit/AppKit.h>
#include "slime_window.h"
#include <assert.h>

static void key(NSWindow *window, NSEventType type) {
    NSEvent *event = [NSEvent keyEventWithType:type location:NSZeroPoint
        modifierFlags:0 timestamp:0 windowNumber:window.windowNumber context:nil
        characters:@"w" charactersIgnoringModifiers:@"w" isARepeat:NO keyCode:13];
    [NSApp postEvent:event atStart:NO];
}

static NSBitmapImageRep *capture(NSView *view) {
    NSBitmapImageRep *snapshot = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:snapshot];
    return snapshot;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        SlimeWindow *win = slime_win_open("Slime window test", 320, 180);
        assert(win);
        NSWindow *window = (__bridge NSWindow *)win;
        NSView *view = window.contentView;
        assert(window.visible && window.firstResponder == view);
        SlimeFrameBuffer fb;
        SlimeInput input;
        assert(slime_fb_init(&fb, 320, 180) == 0);
        assert(slime_win_poll_events(win, &input, &fb) == 1);
        slime_fb_clear(&fb, 0, 0, 255, 255);
        slime_fb_fill_rect(&fb, 0, 0, 320, 90, 255, 0, 0, 255);
        assert(slime_win_present(win, &fb) == 0);
        NSBitmapImageRep *image = capture(view);
        // Screen color management transforms primaries on wide-gamut Macs.
        NSColor *top = [image colorAtX:10 y:10];
        NSColor *bottom = [image colorAtX:10 y:image.pixelsHigh-10];
        assert(top.redComponent > 0.8 && top.greenComponent < 0.4 && top.blueComponent < 0.4);
        assert(bottom.blueComponent > 0.8 && bottom.redComponent < 0.4 && bottom.greenComponent < 0.4);
        slime_fb_clear(&fb, 0, 255, 0, 255);
        assert(slime_win_present(win, &fb) == 0);
        NSColor *next = [capture(view) colorAtX:10 y:10];
        assert(next.greenComponent > 0.8 && next.redComponent < 0.6 && next.blueComponent < 0.4);

        key(window, NSEventTypeKeyDown);
        assert(slime_win_poll_events(win, &input, &fb) == 1);
        assert(slime_input_is_down(&input, 4) && slime_input_was_pressed(&input, 4));
        key(window, NSEventTypeKeyUp);
        assert(slime_win_poll_events(win, &input, &fb) == 1);
        assert(!slime_input_is_down(&input, 4) && slime_input_was_released(&input, 4));
        NSEvent *mouse = [NSEvent mouseEventWithType:NSEventTypeMouseMoved
            location:NSMakePoint(16, 40) modifierFlags:0 timestamp:0
            windowNumber:window.windowNumber context:nil eventNumber:1 clickCount:0 pressure:0];
        [NSApp postEvent:mouse atStart:NO];
        assert(slime_win_poll_events(win, &input, &fb) == 1);
        assert(input.pointer_x == 16 && input.pointer_y == 140);

        [window setContentSize:NSMakeSize(400, 220)];
        assert(slime_win_poll_events(win, &input, &fb) == 1);
        assert(fb.width == 400 && fb.height == 220);
        slime_fb_clear(&fb, 11, 14, 20, 255);
        slime_fb_fill_triangle(&fb, 50, 100, 120, 85, 50, 70, 250, 249, 247, 255);
        slime_fb_draw_circle(&fb, 290, 135, 28, 98, 209, 201, 255);
        slime_fb_draw_text(&fb, 16, 16, "SLIME", 2, 233, 234, 236, 255);
        assert(slime_win_present(win, &fb) == 0);
        if (argc == 2) {
            NSData *png = [capture(view) representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            assert([png writeToFile:[NSString stringWithUTF8String:argv[1]] atomically:YES]);
        }
        [window performClose:nil];
        assert(slime_win_poll_events(win, &input, &fb) == 0);
        SlimeWindowStats stats;
        slime_win_get_stats(win, &stats);
        assert(stats.key_presses && stats.key_releases && stats.pointer_events);
        assert(stats.resize_events && stats.frames_presented == 3 && stats.close_requested);
        slime_fb_free(&fb);
        slime_win_close(win);
    }
}
