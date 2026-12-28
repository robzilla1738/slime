/*
 * Stage D: Accessibility tree validation, programmatic name-based queries/actions,
 * and AccessKit C 0.24.0 platform bridge (AT-SPI2/Orca on Linux, NSAccessibility on macOS,
 * UI Automation on Windows).
 *
 * Zero AccessKit headers leak from this header.
 */
#pragma once

#include "slime_desktop_v1.h"
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct slime_a11y_v1 slime_a11y_v1_t;

slime_io_err_t slime_a11y_create(slime_a11y_v1_t **out_a11y);
void           slime_a11y_destroy(slime_a11y_v1_t *a11y);

/*
 * Atomically validates and stores an accessibility tree snapshot, then pushes it
 * to the attached AccessKit platform adapter (if any).
 *
 * Validation rejects (SLIME_IO_ERR_INVALID_INPUT) any tree containing:
 *   - id == 0 or duplicate id
 *   - invalid role outside SLIME_DESKTOP_ROLE_WINDOW..SLIME_DESKTOP_ROLE_DIALOG
 *   - NULL, empty, whitespace-only, or invalid UTF-8 `name`
 *   - invalid UTF-8 `value`
 *   - dangling `parent_id` or `focus_id`
 *   - non-finite coordinates or negative width/height
 */
slime_io_err_t slime_a11y_commit(
    slime_a11y_v1_t *a11y,
    const slime_desktop_a11y_node_t *nodes,
    size_t count,
    uint64_t focus_id);

/* Optional window metadata and lifecycle notifications. */
slime_io_err_t slime_a11y_set_window_title(slime_a11y_v1_t *a11y, const char *title_utf8);
slime_io_err_t slime_a11y_set_focus_state(slime_a11y_v1_t *a11y, int is_focused);
slime_io_err_t slime_a11y_set_root_bounds(
    slime_a11y_v1_t *a11y,
    double x,
    double y,
    double w,
    double h);

/*
 * Platform adapter attachment (compiled with AccessKit when SLIME_HAS_ACCESSKIT is defined;
 * returns SLIME_IO_ERR_NOT_SUPPORTED otherwise).
 */
slime_io_err_t slime_a11y_attach_linux(slime_a11y_v1_t *a11y);
slime_io_err_t slime_a11y_attach_macos_window(
    slime_a11y_v1_t *a11y,
    void *ns_window,
    const char *window_class_name);
slime_io_err_t slime_a11y_attach_macos_view(slime_a11y_v1_t *a11y, void *ns_view);
slime_io_err_t slime_a11y_attach_windows_hwnd(slime_a11y_v1_t *a11y, void *hwnd);
int            slime_a11y_has_platform_adapter(const slime_a11y_v1_t *a11y);

/*
 * Programmatic query & action API (zero screenshots, zero coordinates).
 * Actions enqueue SLIME_DESKTOP_EV_A11Y_ACTION events consumed via slime_a11y_pop_action.
 */
slime_io_err_t slime_a11y_count(const slime_a11y_v1_t *a11y, size_t *out_count);
slime_io_err_t slime_a11y_find_by_name(
    const slime_a11y_v1_t *a11y,
    const char *name_utf8,
    uint32_t role_or_zero,
    uint64_t *out_id);
slime_io_err_t slime_a11y_get_node(
    const slime_a11y_v1_t *a11y,
    uint64_t id,
    slime_desktop_a11y_node_t *out_node,
    char *name_buf,
    size_t name_cap,
    char *value_buf,
    size_t value_cap);
slime_io_err_t slime_a11y_dispatch_action(
    slime_a11y_v1_t *a11y,
    uint64_t node_id,
    slime_desktop_a11y_action_t action,
    const char *value_utf8);
slime_io_err_t slime_a11y_find_and_action(
    slime_a11y_v1_t *a11y,
    const char *name_utf8,
    uint32_t role_or_zero,
    slime_desktop_a11y_action_t action,
    const char *value_utf8);

/* Pops the oldest queued accessibility action event (1 if popped, 0 if empty). */
int slime_a11y_pop_action(slime_a11y_v1_t *a11y, slime_desktop_event_t *out_ev);

/* Diagnostic string for the most recent validation/adapter error (empty on success). */
const char *slime_a11y_last_error(const slime_a11y_v1_t *a11y);

#ifdef __cplusplus
}
#endif
