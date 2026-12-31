/*
 * Stage F macOS native test: NSMenu construction, shortcuts, separators,
 * disabled/checked flags, target-action dispatch, atomic error rejection,
 * and AccessKit macOS subclassing adapter attach/commit against an NSWindow.
 */
#import <AppKit/AppKit.h>
#include "slime_menu_macos.h"
#include "slime_a11y_v1.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static uint64_t g_last_item_id = 0;
static int g_call_count = 0;

@interface SlimeTestForwarderWindow : NSWindow
@end
@implementation SlimeTestForwarderWindow
@end

static void on_menu_action(uint64_t item_id, void *userdata) {
    int *flag = (int *)userdata;
    if (flag) *flag = 1;
    g_last_item_id = item_id;
    g_call_count++;
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];

        int fired = 0;
        slime_desktop_menu_item_t items[] = {
            { 1, 0, "File",     NULL,          0 },
            { 2, 1, "New",      "Cmd+N",       0 },
            { 3, 1, "Save",     "Cmd+S",       0 },
            { 4, 1, "",         NULL,          0 }, /* separator */
            { 5, 1, "Export",   "Cmd+Shift+E", 1 }, /* disabled */
            { 6, 0, "View",     NULL,          0 },
            { 7, 6, "Word Wrap","Option+Z",    2 }, /* checked */
            { 8, 6, "Find",     NULL,          0 }, /* nested submenu */
            { 9, 8, "Delete",   "Delete",      0 },
        };
        assert(slime_menu_macos_set(items, 9, on_menu_action, &fired) == SLIME_IO_OK);
        assert(NSApp.mainMenu != nil);
        assert(NSApp.mainMenu.numberOfItems == 2);

        NSMenuItem *file_top = [NSApp.mainMenu itemAtIndex:0];
        assert([file_top.title isEqualToString:@"File"]);
        assert(file_top.submenu.numberOfItems == 4);
        assert(!file_top.submenu.autoenablesItems);

        NSMenuItem *save_item = [file_top.submenu itemAtIndex:1];
        assert([save_item.title isEqualToString:@"Save"]);
        assert([save_item.keyEquivalent isEqualToString:@"s"]);
        assert(save_item.keyEquivalentModifierMask == NSEventModifierFlagCommand);
        assert(save_item.enabled);

        assert([file_top.submenu itemAtIndex:2].isSeparatorItem);

        NSMenuItem *export_item = [file_top.submenu itemAtIndex:3];
        assert(!export_item.enabled);
        assert((export_item.keyEquivalentModifierMask &
                (NSEventModifierFlagCommand | NSEventModifierFlagShift)) ==
               (NSEventModifierFlagCommand | NSEventModifierFlagShift));

        NSMenuItem *view_top = [NSApp.mainMenu itemAtIndex:1];
        NSMenuItem *wrap_item = [view_top.submenu itemAtIndex:0];
        assert(wrap_item.state == NSControlStateValueOn);
        assert(wrap_item.keyEquivalentModifierMask == NSEventModifierFlagOption);

        NSMenuItem *find_item = [view_top.submenu itemAtIndex:1];
        assert(find_item.submenu.numberOfItems == 1);
        NSMenuItem *del_item = [find_item.submenu itemAtIndex:0];
        assert([del_item.keyEquivalent isEqualToString:@"\x7f"]);

        /* Invoke real target-action selector for Save (id 3). */
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Warc-performSelector-leaks"
        [save_item.target performSelector:save_item.action withObject:save_item];
#pragma clang diagnostic pop
        assert(fired == 1 && g_last_item_id == 3 && g_call_count == 1);

        /* Atomic rejection of invalid UTF-8 / dangling parent / cycle leaves mainMenu intact. */
        slime_desktop_menu_item_t bad_parent[] = {
            { 1, 99, "Orphan", NULL, 0 },
        };
        assert(slime_menu_macos_set(bad_parent, 1, on_menu_action, &fired) == SLIME_IO_ERR_INVALID_INPUT);
        assert(NSApp.mainMenu.numberOfItems == 2);

        slime_desktop_menu_item_t bad_utf8[] = {
            { 1, 0, "\xFF\xFE", NULL, 0 },
        };
        assert(slime_menu_macos_set(bad_utf8, 1, on_menu_action, &fired) == SLIME_IO_ERR_INVALID_INPUT);
        assert(NSApp.mainMenu.numberOfItems == 2);

        slime_desktop_menu_item_t bad_cycle[] = {
            { 1, 2, "A", NULL, 0 },
            { 2, 1, "B", NULL, 0 },
        };
        assert(slime_menu_macos_set(bad_cycle, 2, on_menu_action, &fired) == SLIME_IO_ERR_INVALID_INPUT);
        assert(NSApp.mainMenu.numberOfItems == 2);

        NSRect rect = NSMakeRect(0, 0, 800, 600);
        NSWindow *win = [[NSWindow alloc] initWithContentRect:rect
                                                    styleMask:NSWindowStyleMaskTitled
                                                      backing:NSBackingStoreBuffered
                                                        defer:NO];
        win.releasedWhenClosed = NO;
        win.contentView = [[NSView alloc] initWithFrame:rect];
        assert(slime_macos_window_class_if_needs_forwarder(NULL) == NULL);
        const char *fwd_cls = slime_macos_window_class_if_needs_forwarder((__bridge void *)win);
        assert(fwd_cls == NULL);
        SlimeTestForwarderWindow *sub_win = [[SlimeTestForwarderWindow alloc]
            initWithContentRect:rect
                      styleMask:NSWindowStyleMaskTitled
                        backing:NSBackingStoreBuffered
                          defer:NO];
        sub_win.releasedWhenClosed = NO;
        const char *sub_cls = slime_macos_window_class_if_needs_forwarder((__bridge void *)sub_win);
        assert(sub_cls != NULL && strcmp(sub_cls, "SlimeTestForwarderWindow") == 0);
        [sub_win close];

        /* Real AccessKit macOS subclassing adapter against an off-screen NSWindow. */
#ifdef SLIME_HAS_ACCESSKIT
        slime_a11y_v1_t *a11y = NULL;
        assert(slime_a11y_create(&a11y) == SLIME_IO_OK);
        assert(slime_a11y_set_window_title(a11y, "Notes") == SLIME_IO_OK);

        slime_desktop_a11y_node_t nodes[] = {
            { 1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600, -1, -1 },
            { 2, 1, SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_MULTILINE, "Note", "Hello", 16, 16, 768, 480, 0, 5 },
            { 3, 1, SLIME_DESKTOP_ROLE_BUTTON, 0, "Save", NULL, 16, 512, 96, 36, -1, -1 },
        };
        assert(slime_a11y_commit(a11y, nodes, 3, 2) == SLIME_IO_OK);
        assert(slime_a11y_attach_macos_window(a11y, (__bridge void *)win, fwd_cls) == SLIME_IO_OK);
        assert(slime_a11y_has_platform_adapter(a11y) == 1);
        assert(slime_a11y_set_focus_state(a11y, 1) == SLIME_IO_OK);
        assert(slime_a11y_commit(a11y, nodes, 3, 3) == SLIME_IO_OK);
        assert(slime_a11y_set_focus_state(a11y, 0) == SLIME_IO_OK);
        slime_a11y_destroy(a11y);
#endif
        [win close];

        slime_menu_macos_clear();
        assert(NSApp.mainMenu == nil);
    }
    puts("test_slime_menu_macos: PASS");
    return 0;
}
