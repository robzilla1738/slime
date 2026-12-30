/*
 * Stage D: Accessibility tree validation, programmatic query/action queue,
 * and AccessKit C 0.24.0 adapter bridge.
 */
#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_a11y_v1.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <pthread.h>
#endif

#ifdef SLIME_HAS_ACCESSKIT
#include <accesskit.h>
#ifndef SLIME_COMPILER_VERSION
#include "../slime-rt-c/slime_version.h"
#endif
#endif

#define SLIME_A11Y_ACTION_CAP 64u
#define SLIME_A11Y_ERR_CAP    192u

typedef struct {
    uint64_t id;
    uint64_t parent_id;
    uint32_t role;
    uint32_t flags;
    char    *name;
    size_t   name_len;
    char    *value;
    size_t   value_len;
    float    x;
    float    y;
    float    w;
    float    h;
    int32_t  text_sel_start;
    int32_t  text_sel_end;
} slime_a11y_owned_node_t;

struct slime_a11y_v1 {
#if defined(_WIN32)
    SRWLOCK                  mu;
#else
    pthread_mutex_t          mu;
    int                      mu_init;
#endif
    slime_a11y_owned_node_t *nodes;
    size_t                   count;
    uint64_t                 focus_id;
    uint64_t                 synthetic_root_id;
    int                      has_single_window_root;
    char                    *window_title;
    size_t                   window_title_len;
    double                   root_x;
    double                   root_y;
    double                   root_w;
    double                   root_h;
    int                      is_focused;
    int                      adapter_active;
    slime_desktop_event_t    actions[SLIME_A11Y_ACTION_CAP];
    size_t                   act_head;
    size_t                   act_count;
    char                     last_error[SLIME_A11Y_ERR_CAP];
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    accesskit_unix_adapter                *unix_adapter;
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    accesskit_macos_subclassing_adapter   *macos_adapter;
#elif defined(_WIN32)
    accesskit_windows_subclassing_adapter *win_adapter;
#endif
#endif
};

static void a11y_lock(slime_a11y_v1_t *a11y) {
#if defined(_WIN32)
    if (a11y) AcquireSRWLockExclusive(&a11y->mu);
#else
    if (a11y && a11y->mu_init) {
        pthread_mutex_lock(&a11y->mu);
    }
#endif
}

static void a11y_unlock(slime_a11y_v1_t *a11y) {
#if defined(_WIN32)
    if (a11y) ReleaseSRWLockExclusive(&a11y->mu);
#else
    if (a11y && a11y->mu_init) {
        pthread_mutex_unlock(&a11y->mu);
    }
#endif
}

static void a11y_set_err(slime_a11y_v1_t *a11y, const char *msg) {
    if (!a11y) return;
    if (!msg) {
        a11y->last_error[0] = '\0';
        return;
    }
    snprintf(a11y->last_error, sizeof(a11y->last_error), "%s", msg);
}

static int is_valid_utf8(const char *s, size_t len) {
    size_t i = 0;
    while (i < len) {
        unsigned char c = (unsigned char)s[i];
        if (c < 0x80u) {
            i++;
        } else if ((c & 0xE0u) == 0xC0u) {
            if (i + 1 >= len || c < 0xC2u) return 0;
            unsigned char c1 = (unsigned char)s[i + 1];
            if ((c1 & 0xC0u) != 0x80u) return 0;
            i += 2;
        } else if ((c & 0xF0u) == 0xE0u) {
            if (i + 2 >= len) return 0;
            unsigned char c1 = (unsigned char)s[i + 1];
            unsigned char c2 = (unsigned char)s[i + 2];
            if ((c1 & 0xC0u) != 0x80u || (c2 & 0xC0u) != 0x80u) return 0;
            if (c == 0xE0u && c1 < 0xA0u) return 0;
            if (c == 0xEDu && c1 >= 0xA0u) return 0;
            i += 3;
        } else if ((c & 0xF8u) == 0xF0u) {
            if (i + 3 >= len || c > 0xF4u) return 0;
            unsigned char c1 = (unsigned char)s[i + 1];
            unsigned char c2 = (unsigned char)s[i + 2];
            unsigned char c3 = (unsigned char)s[i + 3];
            if ((c1 & 0xC0u) != 0x80u || (c2 & 0xC0u) != 0x80u || (c3 & 0xC0u) != 0x80u) return 0;
            if (c == 0xF0u && c1 < 0x90u) return 0;
            if (c == 0xF4u && c1 >= 0x90u) return 0;
            i += 4;
        } else {
            return 0;
        }
    }
    return 1;
}

static int is_blank_utf8(const char *s, size_t len) {
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c != ' ' && c != '\t' && c != '\n' && c != '\r') {
            return 0;
        }
    }
    return 1;
}

#ifdef SLIME_HAS_ACCESSKIT
static size_t utf8_char_count(const char *s, size_t len) {
    size_t count = 0;
    for (size_t i = 0; i < len; i++) {
        if (((unsigned char)s[i] & 0xC0u) != 0x80u) {
            count++;
        }
    }
    return count;
}

static size_t utf8_byte_to_char_idx(const char *s, size_t len, size_t byte_off) {
    if (byte_off > len) byte_off = len;
    size_t idx = 0;
    for (size_t i = 0; i < byte_off; i++) {
        if (((unsigned char)s[i] & 0xC0u) != 0x80u) idx++;
    }
    return idx;
}

static size_t utf8_char_lengths(const char *s, size_t len, uint8_t **out_lens) {
    *out_lens = NULL;
    size_t count = utf8_char_count(s, len);
    if (count == 0) return 0;
    uint8_t *lens = (uint8_t *)malloc(count);
    if (!lens) return 0;
    size_t idx = 0, i = 0;
    while (i < len && idx < count) {
        size_t start = i++;
        while (i < len && ((unsigned char)s[i] & 0xC0u) == 0x80u) i++;
        lens[idx++] = (uint8_t)(i - start);
    }
    *out_lens = lens;
    return idx;
}
#endif

static char *dup_bytes(const char *src, size_t len) {
    char *copy = (char *)malloc(len + 1u);
    if (!copy) return NULL;
    if (len > 0) memcpy(copy, src, len);
    copy[len] = '\0';
    return copy;
}

static void free_nodes(slime_a11y_owned_node_t *nodes, size_t count) {
    if (!nodes) return;
    for (size_t i = 0; i < count; i++) {
        free(nodes[i].name);
        free(nodes[i].value);
    }
    free(nodes);
}

static int find_node_index_locked(const slime_a11y_v1_t *a11y, uint64_t id, size_t *out_idx) {
    for (size_t i = 0; i < a11y->count; i++) {
        if (a11y->nodes[i].id == id) {
            if (out_idx) *out_idx = i;
            return 1;
        }
    }
    return 0;
}

static int valid_role(uint32_t role) {
    return role >= SLIME_DESKTOP_ROLE_WINDOW && role <= SLIME_DESKTOP_ROLE_DIALOG;
}

static void enqueue_action_locked(
    slime_a11y_v1_t *a11y,
    uint64_t node_id,
    slime_desktop_a11y_action_t action,
    const char *value_utf8,
    size_t value_len)
{
    if (a11y->act_count == SLIME_A11Y_ACTION_CAP) {
        a11y->act_head = (a11y->act_head + 1u) % SLIME_A11Y_ACTION_CAP;
        a11y->act_count--;
    }
    size_t tail = (a11y->act_head + a11y->act_count) % SLIME_A11Y_ACTION_CAP;
    slime_desktop_event_t *ev = &a11y->actions[tail];
    memset(ev, 0, sizeof(*ev));
    ev->kind = SLIME_DESKTOP_EV_A11Y_ACTION;
    ev->node_id = node_id;
    ev->button = (uint32_t)action;
    if (value_utf8 && value_len > 0) {
        size_t copy_len = value_len;
        if (copy_len >= SLIME_DESKTOP_TEXT_MAX) {
            copy_len = SLIME_DESKTOP_TEXT_MAX - 1u;
            /* Back off to a UTF-8 code point boundary. */
            while (copy_len > 0 && ((unsigned char)value_utf8[copy_len] & 0xC0u) == 0x80u) {
                copy_len--;
            }
        }
        memcpy(ev->text, value_utf8, copy_len);
        ev->text[copy_len] = '\0';
        ev->text_len = (uint32_t)copy_len;
    }
    a11y->act_count++;
}

#ifdef SLIME_HAS_ACCESSKIT

static uint64_t effective_root_id_locked(const slime_a11y_v1_t *a11y) {
    if (a11y->has_single_window_root && a11y->count > 0) {
        for (size_t i = 0; i < a11y->count; i++) {
            if (a11y->nodes[i].parent_id == 0 && a11y->nodes[i].role == SLIME_DESKTOP_ROLE_WINDOW) {
                return a11y->nodes[i].id;
            }
        }
    }
    return a11y->synthetic_root_id;
}

static accesskit_role map_role(uint32_t role, uint32_t flags) {
    switch (role) {
        case SLIME_DESKTOP_ROLE_WINDOW:    return ACCESSKIT_ROLE_WINDOW;
        case SLIME_DESKTOP_ROLE_LABEL:     return ACCESSKIT_ROLE_LABEL;
        case SLIME_DESKTOP_ROLE_BUTTON:    return ACCESSKIT_ROLE_BUTTON;
        case SLIME_DESKTOP_ROLE_TEXT_BOX:
            return (flags & SLIME_DESKTOP_A11Y_MULTILINE)
                ? ACCESSKIT_ROLE_MULTILINE_TEXT_INPUT
                : ACCESSKIT_ROLE_TEXT_INPUT;
        case SLIME_DESKTOP_ROLE_CHECKBOX:  return ACCESSKIT_ROLE_CHECK_BOX;
        case SLIME_DESKTOP_ROLE_DROPDOWN:  return ACCESSKIT_ROLE_COMBO_BOX;
        case SLIME_DESKTOP_ROLE_LIST:      return ACCESSKIT_ROLE_LIST;
        case SLIME_DESKTOP_ROLE_LIST_ITEM: return ACCESSKIT_ROLE_LIST_ITEM;
        case SLIME_DESKTOP_ROLE_TABLE:     return ACCESSKIT_ROLE_TABLE;
        case SLIME_DESKTOP_ROLE_TAB:       return ACCESSKIT_ROLE_TAB;
        case SLIME_DESKTOP_ROLE_MENU:      return ACCESSKIT_ROLE_MENU;
        case SLIME_DESKTOP_ROLE_MENU_ITEM: return ACCESSKIT_ROLE_MENU_ITEM;
        case SLIME_DESKTOP_ROLE_DIALOG:    return ACCESSKIT_ROLE_DIALOG;
        default:                           return ACCESSKIT_ROLE_UNKNOWN;
    }
}

static void populate_actions(struct accesskit_node *ak, uint32_t role, uint32_t flags) {
    if (flags & SLIME_DESKTOP_A11Y_DISABLED) return;
    switch (role) {
        case SLIME_DESKTOP_ROLE_BUTTON:
        case SLIME_DESKTOP_ROLE_CHECKBOX:
        case SLIME_DESKTOP_ROLE_LIST_ITEM:
        case SLIME_DESKTOP_ROLE_TAB:
        case SLIME_DESKTOP_ROLE_MENU_ITEM:
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_FOCUS);
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_CLICK);
            break;
        case SLIME_DESKTOP_ROLE_DROPDOWN:
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_FOCUS);
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_CLICK);
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_SET_VALUE);
            break;
        case SLIME_DESKTOP_ROLE_TEXT_BOX:
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_FOCUS);
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_SET_VALUE);
            accesskit_node_add_action(ak, ACCESSKIT_ACTION_SET_TEXT_SELECTION);
            break;
        default:
            break;
    }
}

static struct accesskit_tree_update *build_tree_update_locked(const slime_a11y_v1_t *a11y) {
    uint64_t root_id = effective_root_id_locked(a11y);
    uint64_t focus_id = (a11y->focus_id != 0) ? a11y->focus_id : root_id;
    size_t extra_runs = 0;
    uint64_t max_id = root_id;
    for (size_t i = 0; i < a11y->count; i++) {
        if (a11y->nodes[i].id > max_id) max_id = a11y->nodes[i].id;
        if (a11y->nodes[i].role == SLIME_DESKTOP_ROLE_TEXT_BOX) extra_runs++;
    }
    uint64_t next_synth = (max_id < UINT64_MAX - extra_runs - 1u) ? (max_id + 1u) : (1ULL << 61);
    size_t cap = a11y->count + (a11y->has_single_window_root ? 0u : 1u) + extra_runs;
    if (cap == 0u) cap = 1u;

    struct accesskit_tree_update *update =
        accesskit_tree_update_with_capacity_and_focus(cap, (accesskit_node_id)focus_id);
    if (!update) return NULL;

    struct accesskit_tree_info *tree = accesskit_tree_info_new((accesskit_node_id)root_id);
    if (tree) {
        accesskit_tree_info_set_toolkit_name_with_length(tree, "Slime", 5);
        accesskit_tree_info_set_toolkit_version_with_length(
            tree, SLIME_COMPILER_VERSION, sizeof(SLIME_COMPILER_VERSION) - 1);
        accesskit_tree_update_set_tree_info(update, tree);
    }

    if (!a11y->has_single_window_root) {
        struct accesskit_node *root = accesskit_node_new(ACCESSKIT_ROLE_WINDOW);
        const char *title = (a11y->window_title && a11y->window_title_len > 0)
            ? a11y->window_title
            : "Slime Window";
        size_t title_len = (a11y->window_title && a11y->window_title_len > 0)
            ? a11y->window_title_len
            : strlen("Slime Window");
        accesskit_node_set_label_with_length(root, title, title_len);
        if (a11y->root_w > 0.0 && a11y->root_h > 0.0) {
            accesskit_rect bounds = accesskit_rect_new(
                a11y->root_x, a11y->root_y,
                a11y->root_x + a11y->root_w, a11y->root_y + a11y->root_h);
            accesskit_node_set_bounds(root, bounds);
        }
        for (size_t i = 0; i < a11y->count; i++) {
            if (a11y->nodes[i].parent_id == 0) {
                accesskit_node_push_child(root, (accesskit_node_id)a11y->nodes[i].id);
            }
        }
        accesskit_tree_update_push_node(update, (accesskit_node_id)root_id, root);
    }

    for (size_t i = 0; i < a11y->count; i++) {
        const slime_a11y_owned_node_t *n = &a11y->nodes[i];
        struct accesskit_node *ak = accesskit_node_new(map_role(n->role, n->flags));
        if (n->role == SLIME_DESKTOP_ROLE_LABEL) {
            /* AccessKit's AT-SPI2 bridge exposes a label's text from `value`,
             * while VoiceOver/NSAccessibility also reads `label`. */
            if (n->value && n->value_len > 0 && strcmp(n->value, n->name) != 0) {
                size_t comb_len = n->name_len + 2u + n->value_len;
                char *comb = (char *)malloc(comb_len + 1u);
                if (comb) {
                    memcpy(comb, n->name, n->name_len);
                    comb[n->name_len] = ':';
                    comb[n->name_len + 1u] = ' ';
                    memcpy(comb + n->name_len + 2u, n->value, n->value_len);
                    comb[comb_len] = '\0';
                    accesskit_node_set_label_with_length(ak, comb, comb_len);
                    accesskit_node_set_value_with_length(ak, comb, comb_len);
                    free(comb);
                } else {
                    accesskit_node_set_label_with_length(ak, n->name, n->name_len);
                    accesskit_node_set_value_with_length(ak, n->name, n->name_len);
                }
            } else {
                accesskit_node_set_label_with_length(ak, n->name, n->name_len);
                accesskit_node_set_value_with_length(ak, n->name, n->name_len);
            }
        } else {
            accesskit_node_set_label_with_length(ak, n->name, n->name_len);
            if (n->value && n->value_len > 0) {
                accesskit_node_set_value_with_length(ak, n->value, n->value_len);
            }
        }
        if (n->w > 0.0f && n->h > 0.0f) {
            accesskit_rect bounds = accesskit_rect_new(
                (double)n->x, (double)n->y,
                (double)n->x + (double)n->w, (double)n->y + (double)n->h);
            accesskit_node_set_bounds(ak, bounds);
        }
        if (n->flags & SLIME_DESKTOP_A11Y_DISABLED) {
            accesskit_node_set_disabled(ak);
        } else {
            accesskit_node_clear_disabled(ak);
        }
        if (n->role == SLIME_DESKTOP_ROLE_CHECKBOX) {
            accesskit_node_set_toggled(
                ak,
                (n->flags & SLIME_DESKTOP_A11Y_CHECKED)
                    ? ACCESSKIT_TOGGLED_TRUE
                    : ACCESSKIT_TOGGLED_FALSE);
        }
        if (n->flags & SLIME_DESKTOP_A11Y_SELECTED) {
            accesskit_node_set_selected(ak, true);
        }
        if (n->role == SLIME_DESKTOP_ROLE_DROPDOWN) {
            accesskit_node_set_expanded(ak, (n->flags & SLIME_DESKTOP_A11Y_EXPANDED) != 0);
        }
        if (n->role == SLIME_DESKTOP_ROLE_TEXT_BOX) {
            uint64_t run_id = next_synth++;
            struct accesskit_node *run = accesskit_node_new(ACCESSKIT_ROLE_TEXT_RUN);
            const char *txt = n->value ? n->value : "";
            size_t tlen = n->value ? n->value_len : 0u;
            accesskit_node_set_value_with_length(run, txt, tlen);
            uint8_t *char_lens = NULL;
            size_t nchars = utf8_char_lengths(txt, tlen, &char_lens);
            if (nchars > 0 && char_lens) {
                accesskit_node_set_character_lengths(run, nchars, char_lens);
                free(char_lens);
            }
            if (n->w > 0.0f && n->h > 0.0f) {
                accesskit_rect bounds = accesskit_rect_new(
                    (double)n->x, (double)n->y,
                    (double)n->x + (double)n->w, (double)n->y + (double)n->h);
                accesskit_node_set_bounds(run, bounds);
            }
            accesskit_node_push_child(ak, (accesskit_node_id)run_id);
            if (n->text_sel_start >= 0 && n->text_sel_end >= 0) {
                /* std/ui passes UTF-8 byte offsets; AccessKit expects char indices. */
                size_t anchor = utf8_byte_to_char_idx(txt, tlen, (size_t)n->text_sel_start);
                size_t focus = utf8_byte_to_char_idx(txt, tlen, (size_t)n->text_sel_end);
                if (anchor > nchars) anchor = nchars;
                if (focus > nchars) focus = nchars;
                accesskit_text_selection sel;
                sel.anchor.node = (accesskit_node_id)run_id;
                sel.anchor.character_index = anchor;
                sel.focus.node = (accesskit_node_id)run_id;
                sel.focus.character_index = focus;
                accesskit_node_set_text_selection(ak, sel);
            }
            accesskit_tree_update_push_node(update, (accesskit_node_id)run_id, run);
        }
        populate_actions(ak, n->role, n->flags);
        for (size_t j = 0; j < a11y->count; j++) {
            if (a11y->nodes[j].parent_id == n->id) {
                accesskit_node_push_child(ak, (accesskit_node_id)a11y->nodes[j].id);
            }
        }
        accesskit_tree_update_push_node(update, (accesskit_node_id)n->id, ak);
    }

    return update;
}

static struct accesskit_tree_update *ak_update_factory(void *userdata) {
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)userdata;
    a11y_lock(a11y);
    struct accesskit_tree_update *update = build_tree_update_locked(a11y);
    a11y_unlock(a11y);
    return update;
}

static struct accesskit_tree_update *ak_on_activate(void *userdata) {
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)userdata;
    a11y_lock(a11y);
    a11y->adapter_active = 1;
    struct accesskit_tree_update *update = build_tree_update_locked(a11y);
    a11y_unlock(a11y);
    return update;
}

#if defined(__linux__)
static void ak_on_deactivate(void *userdata) {
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)userdata;
    a11y_lock(a11y);
    a11y->adapter_active = 0;
    a11y_unlock(a11y);
}
#endif

static void ak_on_action(struct accesskit_action_request *request, void *userdata) {
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)userdata;
    if (!request) return;
    if (a11y) {
        a11y_lock(a11y);
        size_t idx = 0;
        if (find_node_index_locked(a11y, (uint64_t)request->target_node, &idx) &&
            !(a11y->nodes[idx].flags & SLIME_DESKTOP_A11Y_DISABLED)) {
            uint32_t role = a11y->nodes[idx].role;
            switch (request->action) {
                case ACCESSKIT_ACTION_CLICK:
                    enqueue_action_locked(
                        a11y,
                        (uint64_t)request->target_node,
                        (role == SLIME_DESKTOP_ROLE_CHECKBOX)
                            ? SLIME_DESKTOP_A11Y_ACT_TOGGLE
                            : SLIME_DESKTOP_A11Y_ACT_CLICK,
                        NULL,
                        0);
                    break;
                case ACCESSKIT_ACTION_FOCUS:
                    enqueue_action_locked(
                        a11y, (uint64_t)request->target_node, SLIME_DESKTOP_A11Y_ACT_FOCUS, NULL, 0);
                    break;
                case ACCESSKIT_ACTION_SET_VALUE:
                case ACCESSKIT_ACTION_REPLACE_SELECTED_TEXT:
                    if (request->data.has_value &&
                        request->data.value.tag == ACCESSKIT_ACTION_DATA_VALUE &&
                        request->data.value.value) {
                        const char *v = request->data.value.value;
                        size_t vlen = strlen(v);
                        if (is_valid_utf8(v, vlen)) {
                            enqueue_action_locked(
                                a11y,
                                (uint64_t)request->target_node,
                                SLIME_DESKTOP_A11Y_ACT_SET_VALUE,
                                v,
                                vlen);
                        }
                    }
                    break;
                default:
                    break;
            }
        }
        a11y_unlock(a11y);
    }
    accesskit_action_request_free(request);
}

static void push_platform_update(slime_a11y_v1_t *a11y) {
    if (!a11y) return;
#if defined(__linux__)
    if (a11y->unix_adapter) {
        accesskit_unix_adapter_update_if_active(a11y->unix_adapter, ak_update_factory, a11y);
    }
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) {
        struct accesskit_macos_queued_events *ev =
            accesskit_macos_subclassing_adapter_update_if_active(
                a11y->macos_adapter, ak_update_factory, a11y);
        if (ev) accesskit_macos_queued_events_raise(ev);
    }
#elif defined(_WIN32)
    if (a11y->win_adapter) {
        struct accesskit_windows_queued_events *ev =
            accesskit_windows_subclassing_adapter_update_if_active(
                a11y->win_adapter, ak_update_factory, a11y);
        if (ev) accesskit_windows_queued_events_raise(ev);
    }
#endif
}

#if defined(__APPLE__) && defined(ACCESSKIT_MACOS)
static char g_forwarded_classes[8][96];
static size_t g_forwarded_count = 0;

static void ensure_focus_forwarder(const char *class_name) {
    if (!class_name || !class_name[0] || strcmp(class_name, "NSWindow") == 0) return;
    size_t len = strlen(class_name);
    if (len >= sizeof(g_forwarded_classes[0])) return;
    for (size_t i = 0; i < g_forwarded_count; i++) {
        if (strcmp(g_forwarded_classes[i], class_name) == 0) return;
    }
    if (g_forwarded_count < 8u) {
        memcpy(g_forwarded_classes[g_forwarded_count], class_name, len + 1u);
        g_forwarded_count++;
        accesskit_macos_add_focus_forwarder_to_window_class_with_length(class_name, len);
    }
}
#endif

#else /* !SLIME_HAS_ACCESSKIT */
static void push_platform_update(slime_a11y_v1_t *a11y) { (void)a11y; }
#endif /* SLIME_HAS_ACCESSKIT */

