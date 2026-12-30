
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
