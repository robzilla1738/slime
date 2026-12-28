/*
 * Stage F: macOS native NSMenu menu bar backing `slime_desktop_menu_set`.
 * Compiled with `-fobjc-arc -framework AppKit` only on macOS desktop window builds.
 */
#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include "slime_menu_macos.h"
#include <ctype.h>
#include <string.h>

@interface SlimeMenuTarget : NSObject {
@public
    slime_menu_macos_action_cb callback;
    void *userdata;
}
- (void)menuItemActivated:(NSMenuItem *)sender;
@end

@implementation SlimeMenuTarget
- (void)menuItemActivated:(NSMenuItem *)sender {
    if (callback && sender.tag != 0) {
        callback((uint64_t)sender.tag, userdata);
    }
}
@end

static SlimeMenuTarget *g_menu_target = nil;

static void parse_shortcut(
    const char *shortcut,
    NSString **out_key,
    NSEventModifierFlags *out_mods)
{
    *out_key = @"";
    *out_mods = 0;
    if (!shortcut || !shortcut[0]) return;

    NSEventModifierFlags mods = 0;
    NSString *key = @"";
    const char *p = shortcut;
    while (*p) {
        const char *plus = strchr(p, '+');
        size_t tok_len = plus ? (size_t)(plus - p) : strlen(p);
        NSString *tok = [[NSString alloc] initWithBytes:p
                                                 length:tok_len
                                               encoding:NSUTF8StringEncoding];
        NSString *lower = [tok.lowercaseString
            stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
        if (lower.length == 0) {
            if (!plus) break;
            p = plus + 1;
            continue;
        }
        if ([lower isEqualToString:@"cmd"] || [lower isEqualToString:@"command"] ||
            [lower isEqualToString:@"super"] || [lower isEqualToString:@"meta"]) {
            mods |= NSEventModifierFlagCommand;
        } else if ([lower isEqualToString:@"shift"]) {
            mods |= NSEventModifierFlagShift;
        } else if ([lower isEqualToString:@"alt"] || [lower isEqualToString:@"option"] ||
                   [lower isEqualToString:@"opt"]) {
            mods |= NSEventModifierFlagOption;
        } else if ([lower isEqualToString:@"ctrl"] || [lower isEqualToString:@"control"]) {
            mods |= NSEventModifierFlagControl;
        } else if ([lower isEqualToString:@"enter"] || [lower isEqualToString:@"return"]) {
            key = @"\r";
        } else if ([lower isEqualToString:@"esc"] || [lower isEqualToString:@"escape"]) {
            key = @"\x1b";
        } else if ([lower isEqualToString:@"tab"]) {
            key = @"\t";
        } else if ([lower isEqualToString:@"space"]) {
            key = @" ";
        } else if ([lower isEqualToString:@"backspace"] || [lower isEqualToString:@"delete"]) {
            key = @"\x7f";
        } else if (lower.length == 1) {
            key = lower;
        } else {
            key = lower;
        }
        if (!plus) break;
        p = plus + 1;
    }
    *out_key = key;
    *out_mods = mods;
}

static int has_children(
    const slime_desktop_menu_item_t *items,
    size_t count,
    uint64_t id)
{
    for (size_t i = 0; i < count; i++) {
        if (items[i].parent_id == id) return 1;
    }
    return 0;
}

slime_io_err_t slime_menu_macos_set(
    const slime_desktop_menu_item_t *items,
    size_t count,
    slime_menu_macos_action_cb cb,
    void *userdata)
{
    if (count > 0 && !items) return SLIME_IO_ERR_INVALID_INPUT;
    if (!NSThread.isMainThread) return SLIME_IO_ERR_INVALID_INPUT;

    for (size_t i = 0; i < count; i++) {
        if (items[i].id == 0) return SLIME_IO_ERR_INVALID_INPUT;
        if (items[i].label && items[i].label[0] != '\0') {
            NSString *chk = [[NSString alloc] initWithUTF8String:items[i].label];
            if (!chk) return SLIME_IO_ERR_INVALID_INPUT;
        }
        if (items[i].shortcut && items[i].shortcut[0] != '\0') {
            NSString *chk = [[NSString alloc] initWithUTF8String:items[i].shortcut];
            if (!chk) return SLIME_IO_ERR_INVALID_INPUT;
        }
        for (size_t j = 0; j < i; j++) {
            if (items[j].id == items[i].id) return SLIME_IO_ERR_INVALID_INPUT;
        }
        if (items[i].parent_id != 0) {
            if (items[i].parent_id == items[i].id) return SLIME_IO_ERR_INVALID_INPUT;
            int found = 0;
            for (size_t j = 0; j < count; j++) {
                if (items[j].id == items[i].parent_id) { found = 1; break; }
            }
            if (!found) return SLIME_IO_ERR_INVALID_INPUT;
            uint64_t cur = items[i].parent_id;
            size_t hops = 0;
            while (cur != 0) {
                if (cur == items[i].id || ++hops > count) return SLIME_IO_ERR_INVALID_INPUT;
                uint64_t next = 0;
                for (size_t j = 0; j < count; j++) {
                    if (items[j].id == cur) { next = items[j].parent_id; break; }
                }
                cur = next;
            }
        }
    }

    @autoreleasepool {
        [NSApplication sharedApplication];
        if (count == 0) {
            NSApp.mainMenu = nil;
            g_menu_target = nil;
            return SLIME_IO_OK;
        }

        SlimeMenuTarget *target = [[SlimeMenuTarget alloc] init];
        target->callback = cb;
        target->userdata = userdata;
        g_menu_target = target;

        NSMenu *bar = [[NSMenu alloc] initWithTitle:@"MainMenu"];
        bar.autoenablesItems = NO;

        NSMutableDictionary<NSNumber *, NSMenu *> *submenus = [NSMutableDictionary dictionary];

        /* Pass 1: create container NSMenus for top-level entries and items with children. */
        for (size_t i = 0; i < count; i++) {
            const slime_desktop_menu_item_t *it = &items[i];
            if (it->parent_id == 0 || has_children(items, count, it->id)) {
                NSString *title = it->label ? [NSString stringWithUTF8String:it->label] : @"";
                if (!title) title = @"";
                NSMenu *menu = [[NSMenu alloc] initWithTitle:title];
                menu.autoenablesItems = NO;
                submenus[@(it->id)] = menu;
            }
        }

        /* Pass 2: insert all items in declaration order. */
        for (size_t i = 0; i < count; i++) {
            const slime_desktop_menu_item_t *it = &items[i];
            NSMenu *parent = (it->parent_id == 0) ? bar : submenus[@(it->parent_id)];
            if (!parent) continue;

            if (!it->label || it->label[0] == '\0') {
                [parent addItem:[NSMenuItem separatorItem]];
                continue;
            }

            NSString *title = [NSString stringWithUTF8String:it->label];
            if (!title) return SLIME_IO_ERR_INVALID_INPUT;

            NSString *key = @"";
            NSEventModifierFlags mods = 0;
            parse_shortcut(it->shortcut, &key, &mods);

            NSMenu *sub = submenus[@(it->id)];
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title
                                                          action:sub ? nil : @selector(menuItemActivated:)
                                                   keyEquivalent:sub ? @"" : key];
            if (!sub) {
                item.target = target;
                item.keyEquivalentModifierMask = mods;
                item.tag = (NSInteger)it->id;
            } else {
                item.submenu = sub;
            }
            item.enabled = (it->flags & 1u) == 0u;
            item.state = (it->flags & 2u) ? NSControlStateValueOn : NSControlStateValueOff;
            [parent addItem:item];
        }

        NSApp.mainMenu = bar;
        return SLIME_IO_OK;
    }
}

void slime_menu_macos_clear(void) {
    if (!NSThread.isMainThread) return;
    @autoreleasepool {
        if (NSApp) NSApp.mainMenu = nil;
        if (g_menu_target) {
            g_menu_target->callback = NULL;
            g_menu_target->userdata = NULL;
            g_menu_target = nil;
        }
    }
}

const char *slime_macos_window_class_if_needs_forwarder(void *ns_window) {
    if (!ns_window) return NULL;
    NSWindow *w = (__bridge NSWindow *)ns_window;
    Class cls = object_getClass(w);
    if (!cls || cls == [NSWindow class]) return NULL;
    SEL sel = @selector(accessibilityFocusedUIElement);
    Method own = class_getInstanceMethod(cls, sel);
    Method base = class_getInstanceMethod([NSWindow class], sel);
    if (own && base && own != base) return NULL;
    return class_getName(cls);
}
