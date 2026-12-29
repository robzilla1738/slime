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

slime_io_err_t slime_a11y_create(slime_a11y_v1_t **out_a11y) {
    if (!out_a11y) return SLIME_IO_ERR_INVALID_INPUT;
    *out_a11y = NULL;
    slime_a11y_v1_t *a11y = (slime_a11y_v1_t *)calloc(1, sizeof(*a11y));
    if (!a11y) return SLIME_IO_ERR_NO_SPACE;
#if defined(_WIN32)
    InitializeSRWLock(&a11y->mu);
#else
    if (pthread_mutex_init(&a11y->mu, NULL) != 0) {
        free(a11y);
        return SLIME_IO_ERR_IO;
    }
    a11y->mu_init = 1;
#endif
    a11y->synthetic_root_id = 1u;
    a11y->has_single_window_root = 0;
    *out_a11y = a11y;
    return SLIME_IO_OK;
}

void slime_a11y_destroy(slime_a11y_v1_t *a11y) {
    if (!a11y) return;
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    if (a11y->unix_adapter) {
        accesskit_unix_adapter_free(a11y->unix_adapter);
        a11y->unix_adapter = NULL;
    }
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) {
        accesskit_macos_subclassing_adapter_free(a11y->macos_adapter);
        a11y->macos_adapter = NULL;
    }
#elif defined(_WIN32)
    if (a11y->win_adapter) {
        accesskit_windows_subclassing_adapter_free(a11y->win_adapter);
        a11y->win_adapter = NULL;
    }
#endif
#endif
    free_nodes(a11y->nodes, a11y->count);
    free(a11y->window_title);
#if !defined(_WIN32)
    if (a11y->mu_init) {
        pthread_mutex_destroy(&a11y->mu);
        a11y->mu_init = 0;
    }
#endif
    free(a11y);
}

slime_io_err_t slime_a11y_commit(
    slime_a11y_v1_t *a11y,
    const slime_desktop_a11y_node_t *nodes,
    size_t count,
    uint64_t focus_id)
{
    if (!a11y) return SLIME_IO_ERR_INVALID_INPUT;
    if (count > 0 && !nodes) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "a11y commit received NULL nodes with non-zero count");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_INVALID_INPUT;
    }

    slime_a11y_owned_node_t *owned = NULL;
    if (count > 0) {
        owned = (slime_a11y_owned_node_t *)calloc(count, sizeof(*owned));
        if (!owned) return SLIME_IO_ERR_NO_SPACE;
    }

    uint64_t max_id = 0;
    size_t top_level_count = 0;
    int top_level_is_window = 0;
    char err_buf[SLIME_A11Y_ERR_CAP];
    err_buf[0] = '\0';

    for (size_t i = 0; i < count; i++) {
        const slime_desktop_a11y_node_t *src = &nodes[i];
        if (src->id == 0) {
            snprintf(err_buf, sizeof(err_buf), "a11y node[%zu] has reserved id 0", i);
            goto fail;
        }
        if (!valid_role(src->role)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid role %u",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        if (!src->name) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu (role %u) is missing required name",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        size_t name_len = strlen(src->name);
        if (name_len == 0 || is_blank_utf8(src->name, name_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu (role %u) has empty or blank name",
                     (unsigned long long)src->id, src->role);
            goto fail;
        }
        if (!is_valid_utf8(src->name, name_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid UTF-8 name",
                     (unsigned long long)src->id);
            goto fail;
        }
        size_t value_len = src->value ? strlen(src->value) : 0u;
        if (src->value && !is_valid_utf8(src->value, value_len)) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid UTF-8 value",
                     (unsigned long long)src->id);
            goto fail;
        }
        if (!isfinite(src->x) || !isfinite(src->y) || !isfinite(src->w) || !isfinite(src->h) ||
            src->w < 0.0f || src->h < 0.0f) {
            snprintf(err_buf, sizeof(err_buf), "a11y node %llu has invalid bounds",
                     (unsigned long long)src->id);
            goto fail;
        }
        for (size_t j = 0; j < i; j++) {
            if (owned[j].id == src->id) {
                snprintf(err_buf, sizeof(err_buf), "duplicate a11y node id %llu",
                         (unsigned long long)src->id);
                goto fail;
            }
        }
        if (src->id > max_id) max_id = src->id;
        if (src->parent_id == 0) {
            top_level_count++;
            top_level_is_window = (src->role == SLIME_DESKTOP_ROLE_WINDOW);
        }

        owned[i].id = src->id;
        owned[i].parent_id = src->parent_id;
        owned[i].role = src->role;
        owned[i].flags = src->flags;
        owned[i].name = dup_bytes(src->name, name_len);
        owned[i].name_len = name_len;
        if (!owned[i].name) {
            free_nodes(owned, count);
            return SLIME_IO_ERR_NO_SPACE;
        }
        if (src->value) {
            owned[i].value = dup_bytes(src->value, value_len);
            owned[i].value_len = value_len;
            if (!owned[i].value) {
                free_nodes(owned, count);
                return SLIME_IO_ERR_NO_SPACE;
            }
        }
        owned[i].x = src->x;
        owned[i].y = src->y;
        owned[i].w = src->w;
        owned[i].h = src->h;
        owned[i].text_sel_start = src->text_sel_start;
        owned[i].text_sel_end = src->text_sel_end;
    }

    int focus_found = (focus_id == 0);
    for (size_t i = 0; i < count; i++) {
        if (owned[i].id == focus_id) focus_found = 1;
        uint64_t pid = owned[i].parent_id;
        if (pid != 0) {
            if (pid == owned[i].id) {
                snprintf(err_buf, sizeof(err_buf), "a11y node %llu cannot parent itself",
                         (unsigned long long)owned[i].id);
                goto fail;
            }
            int found = 0;
            for (size_t j = 0; j < count; j++) {
                if (owned[j].id == pid) {
                    found = 1;
                    break;
                }
            }
            if (!found) {
                snprintf(err_buf, sizeof(err_buf), "a11y node %llu references missing parent %llu",
                         (unsigned long long)owned[i].id, (unsigned long long)pid);
                goto fail;
            }
            /* Walk ancestor chain bounded by count to reject cycles. */
            uint64_t cur = pid;
            size_t hops = 0;
            while (cur != 0) {
                if (cur == owned[i].id || ++hops > count) {
                    snprintf(err_buf, sizeof(err_buf), "a11y parent cycle detected at node %llu",
                             (unsigned long long)owned[i].id);
                    goto fail;
                }
                uint64_t next = 0;
                for (size_t j = 0; j < count; j++) {
                    if (owned[j].id == cur) { next = owned[j].parent_id; break; }
                }
                cur = next;
            }
        }
    }
    if (!focus_found) {
        snprintf(err_buf, sizeof(err_buf), "a11y focus_id %llu not found in committed tree",
                 (unsigned long long)focus_id);
        goto fail;
    }

    int single_window_root = (top_level_count == 1 && top_level_is_window);
    uint64_t synth_id = 1u;
    if (!single_window_root) {
        if (max_id < UINT64_MAX) {
            synth_id = max_id + 1u;
        } else {
            /* Fall back to finding any unused positive ID. */
            uint64_t candidate = 1u;
            for (;;) {
                int used = 0;
                for (size_t i = 0; i < count; i++) {
                    if (owned[i].id == candidate) { used = 1; break; }
                }
                if (!used) { synth_id = candidate; break; }
                candidate++;
            }
        }
    }

    a11y_lock(a11y);
    slime_a11y_owned_node_t *old_nodes = a11y->nodes;
    size_t old_count = a11y->count;
    a11y->nodes = owned;
    a11y->count = count;
    a11y->focus_id = focus_id;
    a11y->has_single_window_root = single_window_root;
    a11y->synthetic_root_id = synth_id;
    a11y_set_err(a11y, NULL);
    a11y_unlock(a11y);

    free_nodes(old_nodes, old_count);
    push_platform_update(a11y);
    return SLIME_IO_OK;

fail:
    free_nodes(owned, count);
    a11y_lock(a11y);
    a11y_set_err(a11y, err_buf);
    a11y_unlock(a11y);
    return SLIME_IO_ERR_INVALID_INPUT;
}

slime_io_err_t slime_a11y_set_window_title(slime_a11y_v1_t *a11y, const char *title_utf8) {
    if (!a11y) return SLIME_IO_ERR_INVALID_INPUT;
    size_t len = title_utf8 ? strlen(title_utf8) : 0u;
    if (title_utf8 && !is_valid_utf8(title_utf8, len)) return SLIME_IO_ERR_INVALID_INPUT;
    char *copy = (title_utf8 && len > 0) ? dup_bytes(title_utf8, len) : NULL;
    if (title_utf8 && len > 0 && !copy) return SLIME_IO_ERR_NO_SPACE;

    a11y_lock(a11y);
    char *old = a11y->window_title;
    a11y->window_title = copy;
    a11y->window_title_len = len;
    a11y_unlock(a11y);
    free(old);
    push_platform_update(a11y);
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_set_focus_state(slime_a11y_v1_t *a11y, int is_focused) {
    if (!a11y) return SLIME_IO_ERR_INVALID_INPUT;
    a11y_lock(a11y);
    a11y->is_focused = (is_focused != 0);
    a11y_unlock(a11y);
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    if (a11y->unix_adapter) {
        accesskit_unix_adapter_update_window_focus_state(a11y->unix_adapter, is_focused != 0);
    }
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) {
        struct accesskit_macos_queued_events *ev =
            accesskit_macos_subclassing_adapter_update_view_focus_state(
                a11y->macos_adapter, is_focused != 0);
        if (ev) accesskit_macos_queued_events_raise(ev);
    }
#endif
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_set_root_bounds(
    slime_a11y_v1_t *a11y,
    double x,
    double y,
    double w,
    double h)
{
    if (!a11y || !isfinite(x) || !isfinite(y) || !isfinite(w) || !isfinite(h) || w < 0.0 || h < 0.0) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    a11y_lock(a11y);
    a11y->root_x = x;
    a11y->root_y = y;
    a11y->root_w = w;
    a11y->root_h = h;
    a11y_unlock(a11y);
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    if (a11y->unix_adapter) {
        accesskit_rect rect = accesskit_rect_new(x, y, x + w, y + h);
        accesskit_unix_adapter_set_root_window_bounds(a11y->unix_adapter, rect, rect);
    }
#endif
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_attach_linux(slime_a11y_v1_t *a11y) {
    if (!a11y) return SLIME_IO_ERR_INVALID_INPUT;
#if defined(SLIME_HAS_ACCESSKIT) && defined(__linux__)
    if (a11y->unix_adapter) return SLIME_IO_OK;
    a11y->unix_adapter = accesskit_unix_adapter_new(
        ak_on_activate, a11y,
        ak_on_action, a11y,
        ak_on_deactivate, a11y);
    if (!a11y->unix_adapter) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "accesskit_unix_adapter_new failed");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_NOT_SUPPORTED;
    }
    if (a11y->root_w > 0.0 && a11y->root_h > 0.0) {
        accesskit_rect rect = accesskit_rect_new(
            a11y->root_x, a11y->root_y, a11y->root_x + a11y->root_w, a11y->root_y + a11y->root_h);
        accesskit_unix_adapter_set_root_window_bounds(a11y->unix_adapter, rect, rect);
    }
    accesskit_unix_adapter_update_window_focus_state(a11y->unix_adapter, a11y->is_focused != 0);
    return SLIME_IO_OK;
#else
    (void)a11y;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

slime_io_err_t slime_a11y_attach_macos_window(
    slime_a11y_v1_t *a11y,
    void *ns_window,
    const char *window_class_name)
{
    if (!a11y || !ns_window) return SLIME_IO_ERR_INVALID_INPUT;
#if defined(SLIME_HAS_ACCESSKIT) && defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) return SLIME_IO_OK;
    if (window_class_name) {
        ensure_focus_forwarder(window_class_name);
    }
    a11y->macos_adapter = accesskit_macos_subclassing_adapter_for_window(
        ns_window, ak_on_activate, a11y, ak_on_action, a11y);
    if (!a11y->macos_adapter) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "accesskit_macos_subclassing_adapter_for_window failed");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_NOT_SUPPORTED;
    }
    return SLIME_IO_OK;
#else
    (void)ns_window;
    (void)window_class_name;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

slime_io_err_t slime_a11y_attach_macos_view(slime_a11y_v1_t *a11y, void *ns_view) {
    if (!a11y || !ns_view) return SLIME_IO_ERR_INVALID_INPUT;
#if defined(SLIME_HAS_ACCESSKIT) && defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    if (a11y->macos_adapter) return SLIME_IO_OK;
    a11y->macos_adapter = accesskit_macos_subclassing_adapter_new(
        ns_view, ak_on_activate, a11y, ak_on_action, a11y);
    if (!a11y->macos_adapter) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "accesskit_macos_subclassing_adapter_new failed");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_NOT_SUPPORTED;
    }
    return SLIME_IO_OK;
#else
    (void)ns_view;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

slime_io_err_t slime_a11y_attach_windows_hwnd(slime_a11y_v1_t *a11y, void *hwnd) {
    if (!a11y || !hwnd) return SLIME_IO_ERR_INVALID_INPUT;
#if defined(SLIME_HAS_ACCESSKIT) && defined(_WIN32)
    if (a11y->win_adapter) return SLIME_IO_OK;
    /* Caller must invoke before the HWND is shown or focused (AccessKit panics otherwise). */
    a11y->win_adapter = accesskit_windows_subclassing_adapter_new(
        (HWND)hwnd, ak_on_activate, a11y, ak_on_action, a11y);
    if (!a11y->win_adapter) {
        a11y_lock(a11y);
        a11y_set_err(a11y, "accesskit_windows_subclassing_adapter_new failed");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_NOT_SUPPORTED;
    }
    return SLIME_IO_OK;
#else
    (void)hwnd;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

int slime_a11y_has_platform_adapter(const slime_a11y_v1_t *a11y) {
    if (!a11y) return 0;
#ifdef SLIME_HAS_ACCESSKIT
#if defined(__linux__)
    return a11y->unix_adapter != NULL;
#elif defined(__APPLE__) && defined(ACCESSKIT_MACOS)
    return a11y->macos_adapter != NULL;
#elif defined(_WIN32)
    return a11y->win_adapter != NULL;
#endif
#endif
    return 0;
}

slime_io_err_t slime_a11y_count(const slime_a11y_v1_t *a11y, size_t *out_count) {
    if (!a11y || !out_count) return SLIME_IO_ERR_INVALID_INPUT;
    slime_a11y_v1_t *mut = (slime_a11y_v1_t *)a11y;
    a11y_lock(mut);
    *out_count = a11y->count;
    a11y_unlock(mut);
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_find_by_name(
    const slime_a11y_v1_t *a11y,
    const char *name_utf8,
    uint32_t role_or_zero,
    uint64_t *out_id)
{
    if (!a11y || !name_utf8 || !name_utf8[0] || !out_id) return SLIME_IO_ERR_INVALID_INPUT;
    if (role_or_zero != 0 && !valid_role(role_or_zero)) return SLIME_IO_ERR_INVALID_INPUT;
    *out_id = 0;

    slime_a11y_v1_t *mut = (slime_a11y_v1_t *)a11y;
    slime_io_err_t err = SLIME_IO_ERR_NOT_FOUND;
    a11y_lock(mut);
    for (size_t i = 0; i < a11y->count; i++) {
        const slime_a11y_owned_node_t *n = &a11y->nodes[i];
        if (role_or_zero != 0 && n->role != role_or_zero) continue;
        if (strcmp(n->name, name_utf8) == 0) {
            *out_id = n->id;
            err = SLIME_IO_OK;
            break;
        }
    }
    a11y_unlock(mut);
    return err;
}

slime_io_err_t slime_a11y_get_node(
    const slime_a11y_v1_t *a11y,
    uint64_t id,
    slime_desktop_a11y_node_t *out_node,
    char *name_buf,
    size_t name_cap,
    char *value_buf,
    size_t value_cap)
{
    if (!a11y || id == 0 || !out_node) return SLIME_IO_ERR_INVALID_INPUT;
    slime_a11y_v1_t *mut = (slime_a11y_v1_t *)a11y;
    a11y_lock(mut);
    size_t idx = 0;
    if (!find_node_index_locked(a11y, id, &idx)) {
        a11y_unlock(mut);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    const slime_a11y_owned_node_t *n = &a11y->nodes[idx];
    memset(out_node, 0, sizeof(*out_node));
    out_node->id = n->id;
    out_node->parent_id = n->parent_id;
    out_node->role = n->role;
    out_node->flags = n->flags;
    out_node->x = n->x;
    out_node->y = n->y;
    out_node->w = n->w;
    out_node->h = n->h;
    out_node->text_sel_start = n->text_sel_start;
    out_node->text_sel_end = n->text_sel_end;
    if (name_buf && name_cap > 0) {
        snprintf(name_buf, name_cap, "%s", n->name ? n->name : "");
        out_node->name = name_buf;
    }
    if (value_buf && value_cap > 0) {
        snprintf(value_buf, value_cap, "%s", n->value ? n->value : "");
        out_node->value = value_buf;
    }
    a11y_unlock(mut);
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_dispatch_action(
    slime_a11y_v1_t *a11y,
    uint64_t node_id,
    slime_desktop_a11y_action_t action,
    const char *value_utf8)
{
    if (!a11y || node_id == 0) return SLIME_IO_ERR_INVALID_INPUT;
    if (action < SLIME_DESKTOP_A11Y_ACT_CLICK || action > SLIME_DESKTOP_A11Y_ACT_TOGGLE) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    size_t vlen = value_utf8 ? strlen(value_utf8) : 0u;
    if (value_utf8 && !is_valid_utf8(value_utf8, vlen)) return SLIME_IO_ERR_INVALID_INPUT;

    a11y_lock(a11y);
    size_t idx = 0;
    if (!find_node_index_locked(a11y, node_id, &idx)) {
        a11y_set_err(a11y, "a11y action target node not found");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    const slime_a11y_owned_node_t *n = &a11y->nodes[idx];
    if (n->flags & SLIME_DESKTOP_A11Y_DISABLED) {
        a11y_set_err(a11y, "a11y action rejected on disabled control");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (action == SLIME_DESKTOP_A11Y_ACT_SET_VALUE &&
        n->role != SLIME_DESKTOP_ROLE_TEXT_BOX && n->role != SLIME_DESKTOP_ROLE_DROPDOWN) {
        a11y_set_err(a11y, "set_value requires a text box or dropdown control");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (action == SLIME_DESKTOP_A11Y_ACT_TOGGLE && n->role != SLIME_DESKTOP_ROLE_CHECKBOX) {
        a11y_set_err(a11y, "toggle requires a checkbox control");
        a11y_unlock(a11y);
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    enqueue_action_locked(a11y, node_id, action, value_utf8, vlen);
    a11y_set_err(a11y, NULL);
    a11y_unlock(a11y);
    return SLIME_IO_OK;
}

slime_io_err_t slime_a11y_find_and_action(
    slime_a11y_v1_t *a11y,
    const char *name_utf8,
    uint32_t role_or_zero,
    slime_desktop_a11y_action_t action,
    const char *value_utf8)
{
    uint64_t id = 0;
    slime_io_err_t err = slime_a11y_find_by_name(a11y, name_utf8, role_or_zero, &id);
    if (err != SLIME_IO_OK) return err;
    return slime_a11y_dispatch_action(a11y, id, action, value_utf8);
}

int slime_a11y_pop_action(slime_a11y_v1_t *a11y, slime_desktop_event_t *out_ev) {
    if (!a11y || !out_ev) return 0;
    a11y_lock(a11y);
    if (a11y->act_count == 0) {
        a11y_unlock(a11y);
        return 0;
    }
    *out_ev = a11y->actions[a11y->act_head];
    a11y->act_head = (a11y->act_head + 1u) % SLIME_A11Y_ACTION_CAP;
    a11y->act_count--;
    a11y_unlock(a11y);
    return 1;
}

const char *slime_a11y_last_error(const slime_a11y_v1_t *a11y) {
    return a11y ? a11y->last_error : "";
}
