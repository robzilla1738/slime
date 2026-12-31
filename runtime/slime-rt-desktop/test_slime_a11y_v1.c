/*
 * Stage D C11 unit tests: unnamed-control rejection, atomic commit, cycle/UTF-8
 * validation, programmatic name-based actions (click/focus/set_value/toggle),
 * and live AccessKit Unix adapter smoke test on Linux.
 */
#include "slime_a11y_v1.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static slime_desktop_a11y_node_t make_node(
    uint64_t id,
    uint64_t parent_id,
    uint32_t role,
    uint32_t flags,
    const char *name,
    const char *value,
    float x, float y, float w, float h)
{
    slime_desktop_a11y_node_t n;
    memset(&n, 0, sizeof(n));
    n.id = id;
    n.parent_id = parent_id;
    n.role = role;
    n.flags = flags;
    n.name = name;
    n.value = value;
    n.x = x; n.y = y; n.w = w; n.h = h;
    n.text_sel_start = -1;
    n.text_sel_end = -1;
    return n;
}

int main(void) {
    slime_a11y_v1_t *a11y = NULL;
    assert(slime_a11y_create(&a11y) == SLIME_IO_OK);
    assert(a11y != NULL);
    assert(slime_a11y_set_window_title(a11y, "Notes") == SLIME_IO_OK);
    assert(slime_a11y_set_root_bounds(a11y, 0, 0, 800, 600) == SLIME_IO_OK);

    /* 1. Reject unnamed controls (NULL, empty, blank). */
    slime_desktop_a11y_node_t unnamed_null[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600),
        make_node(2, 1, SLIME_DESKTOP_ROLE_BUTTON, 0, NULL, NULL, 10, 10, 80, 32),
    };
    assert(slime_a11y_commit(a11y, unnamed_null, 2, 2) == SLIME_IO_ERR_INVALID_INPUT);
    assert(strstr(slime_a11y_last_error(a11y), "missing required name") != NULL);

    slime_desktop_a11y_node_t unnamed_empty[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600),
        make_node(2, 1, SLIME_DESKTOP_ROLE_BUTTON, 0, "", NULL, 10, 10, 80, 32),
    };
    assert(slime_a11y_commit(a11y, unnamed_empty, 2, 2) == SLIME_IO_ERR_INVALID_INPUT);
    assert(strstr(slime_a11y_last_error(a11y), "empty or blank") != NULL);

    slime_desktop_a11y_node_t unnamed_blank[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600),
        make_node(2, 1, SLIME_DESKTOP_ROLE_TEXT_BOX, 0, "  \t\n ", "", 10, 10, 200, 32),
    };
    assert(slime_a11y_commit(a11y, unnamed_blank, 2, 2) == SLIME_IO_ERR_INVALID_INPUT);

    /* 2. Reject invalid role, duplicate id, missing parent, cycle, dangling focus, bad UTF-8. */
    slime_desktop_a11y_node_t bad_role[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_SCROLL_VIEW + 1u, 0, "Bad", NULL, 0, 0, 10, 10),
    };
    assert(slime_a11y_commit(a11y, bad_role, 1, 0) == SLIME_IO_ERR_INVALID_INPUT);

    slime_desktop_a11y_node_t dup_id[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600),
        make_node(1, 0, SLIME_DESKTOP_ROLE_BUTTON, 0, "Save", NULL, 10, 10, 80, 32),
    };
    assert(slime_a11y_commit(a11y, dup_id, 2, 0) == SLIME_IO_ERR_INVALID_INPUT);

    slime_desktop_a11y_node_t missing_parent[] = {
        make_node(2, 99, SLIME_DESKTOP_ROLE_BUTTON, 0, "Save", NULL, 10, 10, 80, 32),
    };
    assert(slime_a11y_commit(a11y, missing_parent, 1, 0) == SLIME_IO_ERR_INVALID_INPUT);

    slime_desktop_a11y_node_t cycle[] = {
        make_node(1, 2, SLIME_DESKTOP_ROLE_LIST, 0, "A", NULL, 0, 0, 100, 100),
        make_node(2, 1, SLIME_DESKTOP_ROLE_LIST_ITEM, 0, "B", NULL, 0, 0, 100, 20),
    };
    assert(slime_a11y_commit(a11y, cycle, 2, 0) == SLIME_IO_ERR_INVALID_INPUT);
    assert(strstr(slime_a11y_last_error(a11y), "cycle") != NULL);

    slime_desktop_a11y_node_t bad_utf8[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_BUTTON, 0, "\xFF\xFE", NULL, 0, 0, 10, 10),
    };
    assert(slime_a11y_commit(a11y, bad_utf8, 1, 0) == SLIME_IO_ERR_INVALID_INPUT);

    slime_desktop_a11y_node_t valid[] = {
        make_node(1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 800, 600),
        make_node(2, 1, SLIME_DESKTOP_ROLE_LABEL, 0, "Status", "Ready", 16, 16, 200, 24),
        make_node(3, 1, SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_MULTILINE, "Note", "Zoë, 東京", 16, 56, 768, 400),
        make_node(4, 1, SLIME_DESKTOP_ROLE_CHECKBOX, SLIME_DESKTOP_A11Y_CHECKED, "Word wrap", NULL, 16, 470, 140, 28),
        make_node(5, 1, SLIME_DESKTOP_ROLE_BUTTON, 0, "Save", NULL, 16, 520, 96, 36),
        make_node(6, 1, SLIME_DESKTOP_ROLE_BUTTON, SLIME_DESKTOP_A11Y_DISABLED, "Delete", NULL, 128, 520, 96, 36),
        make_node(7, 1, SLIME_DESKTOP_ROLE_SCROLL_VIEW, 0, "Viewport", NULL, 16, 56, 768, 400),
    };
    valid[2].text_sel_start = 0;
    valid[2].text_sel_end = 3;

    /* Bad focus_id rejected before mutating tree. */
    assert(slime_a11y_commit(a11y, valid, 7, 999) == SLIME_IO_ERR_INVALID_INPUT);
    size_t cnt = 99;
    assert(slime_a11y_count(a11y, &cnt) == SLIME_IO_OK && cnt == 0);

    /* 3. Valid commit succeeds atomically. */
    assert(slime_a11y_commit(a11y, valid, 7, 3) == SLIME_IO_OK);
    assert(slime_a11y_count(a11y, &cnt) == SLIME_IO_OK && cnt == 7);

    /* Failed follow-up commit preserves the valid snapshot. */
    assert(slime_a11y_commit(a11y, unnamed_empty, 2, 2) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_a11y_count(a11y, &cnt) == SLIME_IO_OK && cnt == 7);

    /* 4. Programmatic name-based lookup & actions (zero screenshots, zero positions). */
    uint64_t save_id = 0, scroll_id = 0;
    assert(slime_a11y_find_by_name(a11y, "Save", SLIME_DESKTOP_ROLE_BUTTON, &save_id) == SLIME_IO_OK);
    assert(save_id == 5);
    assert(slime_a11y_find_by_name(a11y, "Save", SLIME_DESKTOP_ROLE_LABEL, &save_id) == SLIME_IO_ERR_NOT_FOUND);
    assert(slime_a11y_find_by_name(a11y, "Viewport", SLIME_DESKTOP_ROLE_SCROLL_VIEW, &scroll_id) == SLIME_IO_OK);
    assert(scroll_id == 7);
    assert(slime_a11y_find_by_name(a11y, "Viewport", SLIME_DESKTOP_ROLE_LIST, &scroll_id) == SLIME_IO_ERR_NOT_FOUND);

    slime_desktop_a11y_node_t got;
    char name_buf[64], val_buf[64];
    assert(slime_a11y_get_node(a11y, 3, &got, name_buf, sizeof(name_buf), val_buf, sizeof(val_buf)) == SLIME_IO_OK);
    assert(strcmp(name_buf, "Note") == 0);
    assert(strcmp(val_buf, "Zoë, 東京") == 0);
    assert(got.text_sel_start == 0 && got.text_sel_end == 3);

    assert(slime_a11y_find_and_action(a11y, "Save", SLIME_DESKTOP_ROLE_BUTTON, SLIME_DESKTOP_A11Y_ACT_CLICK, NULL) == SLIME_IO_OK);
    assert(slime_a11y_find_and_action(a11y, "Note", SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_ACT_SET_VALUE, "Saved note") == SLIME_IO_OK);
    assert(slime_a11y_find_and_action(a11y, "Word wrap", SLIME_DESKTOP_ROLE_CHECKBOX, SLIME_DESKTOP_A11Y_ACT_TOGGLE, NULL) == SLIME_IO_OK);
    assert(slime_a11y_find_and_action(a11y, "Note", SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_ACT_FOCUS, NULL) == SLIME_IO_OK);

    /* Disabled and mismatched role actions are rejected. */
    assert(slime_a11y_find_and_action(a11y, "Delete", SLIME_DESKTOP_ROLE_BUTTON, SLIME_DESKTOP_A11Y_ACT_CLICK, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_a11y_find_and_action(a11y, "Save", SLIME_DESKTOP_ROLE_BUTTON, SLIME_DESKTOP_A11Y_ACT_SET_VALUE, "nope") == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_a11y_find_and_action(a11y, "Save", SLIME_DESKTOP_ROLE_BUTTON, SLIME_DESKTOP_A11Y_ACT_TOGGLE, NULL) == SLIME_IO_ERR_INVALID_INPUT);

    slime_desktop_event_t ev;
    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.kind == SLIME_DESKTOP_EV_A11Y_ACTION && ev.node_id == 5 && ev.button == SLIME_DESKTOP_A11Y_ACT_CLICK);

    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.kind == SLIME_DESKTOP_EV_A11Y_ACTION && ev.node_id == 3 && ev.button == SLIME_DESKTOP_A11Y_ACT_SET_VALUE);
    assert(strcmp(ev.text, "Saved note") == 0 && ev.text_len == strlen("Saved note"));

    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.kind == SLIME_DESKTOP_EV_A11Y_ACTION && ev.node_id == 4 && ev.button == SLIME_DESKTOP_A11Y_ACT_TOGGLE);

    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.kind == SLIME_DESKTOP_EV_A11Y_ACTION && ev.node_id == 3 && ev.button == SLIME_DESKTOP_A11Y_ACT_FOCUS);

    assert(slime_a11y_pop_action(a11y, &ev) == 0);

    /* SET_VALUE supports >127 B payloads and backs off on UTF-8 boundary past TEXT_MAX-1. */
    char long_val[501];
    memset(long_val, 'x', 500);
    long_val[500] = '\0';
    assert(slime_a11y_find_and_action(a11y, "Note", SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_ACT_SET_VALUE, long_val) == SLIME_IO_OK);
    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.text_len == 500u && strcmp(ev.text, long_val) == 0);

    char over_utf8[SLIME_DESKTOP_TEXT_MAX + 1u];
    over_utf8[0] = 'a';
    for (size_t i = 1u; i + 3u <= SLIME_DESKTOP_TEXT_MAX; i += 3u) {
        memcpy(over_utf8 + i, "\xE6\x9D\xB1", 3u);
    }
    over_utf8[SLIME_DESKTOP_TEXT_MAX] = '\0';
    assert(slime_a11y_find_and_action(a11y, "Note", SLIME_DESKTOP_ROLE_TEXT_BOX, SLIME_DESKTOP_A11Y_ACT_SET_VALUE, over_utf8) == SLIME_IO_OK);
    assert(slime_a11y_pop_action(a11y, &ev) == 1);
    assert(ev.text_len == SLIME_DESKTOP_TEXT_MAX - 3u);
    assert(ev.text[ev.text_len] == '\0' && memcmp(ev.text, over_utf8, ev.text_len) == 0);

    /* 5. Real AccessKit Unix adapter attach + update when built with AccessKit on Linux. */
#if defined(SLIME_HAS_ACCESSKIT) && defined(__linux__)
    assert(slime_a11y_attach_linux(a11y) == SLIME_IO_OK);
    assert(slime_a11y_has_platform_adapter(a11y) == 1);
    assert(slime_a11y_set_focus_state(a11y, 1) == SLIME_IO_OK);
    assert(slime_a11y_commit(a11y, valid, 7, 5) == SLIME_IO_OK);
    assert(slime_a11y_set_focus_state(a11y, 0) == SLIME_IO_OK);
#endif

    slime_a11y_destroy(a11y);
    puts("test_slime_a11y_v1: PASS");
    return 0;
}
