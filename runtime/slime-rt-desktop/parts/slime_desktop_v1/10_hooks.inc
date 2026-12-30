
/* ---------- Stage D & F Hooks ---------- */

#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
static void on_macos_menu_action(uint64_t item_id, void *userdata) {
    slime_desktop_v1_t *ctx = (slime_desktop_v1_t *)userdata;
    if (!ctx) return;
    slime_desktop_event_t ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_MENU_ACTION;
    ev.node_id = item_id;
    (void)queue_push(ctx, &ev);
}
#endif

slime_io_err_t slime_desktop_a11y_commit(
    slime_desktop_v1_t *ctx, uint64_t win,
    const slime_desktop_a11y_node_t *nodes, size_t count, uint64_t focus_id
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_A11Y)
    if (!w->a11y) return SLIME_IO_ERR_NOT_SUPPORTED;
    return slime_a11y_commit(w->a11y, nodes, count, focus_id);
#else
    (void)nodes; (void)count; (void)focus_id;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

slime_io_err_t slime_desktop_menu_set(
    slime_desktop_v1_t *ctx, uint64_t win,
    const slime_desktop_menu_item_t *items, size_t count
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->kind != SLIME_DESKTOP_BACKEND_SDL_COCOA) return SLIME_IO_OK;
    slime_io_err_t err = slime_menu_macos_set(items, count, on_macos_menu_action, ctx);
    if (err == SLIME_IO_OK) ctx->owns_macos_menu = (count > 0);
    return err;
#else
    (void)items; (void)count;
    return SLIME_IO_OK;
#endif
}
