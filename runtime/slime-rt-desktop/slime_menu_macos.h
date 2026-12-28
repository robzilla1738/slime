/*
 * Stage F: macOS native NSMenu menu bar implementation for `slime_desktop_menu_set`.
 */
#pragma once

#include "slime_desktop_v1.h"
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*slime_menu_macos_action_cb)(uint64_t item_id, void *userdata);

slime_io_err_t slime_menu_macos_set(
    const slime_desktop_menu_item_t *items,
    size_t count,
    slime_menu_macos_action_cb cb,
    void *userdata);

void slime_menu_macos_clear(void);

/*
 * Returns the Objective-C class name of `ns_window` if it is an NSWindow subclass
 * that does not override `accessibilityFocusedUIElement` (e.g. SDL3's window class),
 * or NULL if AccessKit's focus forwarder should not be installed.
 */
const char *slime_macos_window_class_if_needs_forwarder(void *ns_window);

#ifdef __cplusplus
}
#endif
