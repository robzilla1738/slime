
/* ---------- Frame Pacing ---------- */

slime_io_err_t slime_desktop_begin_frame(
    slime_desktop_v1_t *ctx, uint64_t win, uint64_t *out_dt_ns
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_dt_ns) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    uint64_t now = mono_now_ns();
    uint64_t dt = now > w->last_frame_ns ? (now - w->last_frame_ns) : 0u;
    w->last_frame_ns = now;
    w->stats.last_dt_ns = dt;
    *out_dt_ns = dt;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_end_frame(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_RenderPresent(w->sdl_ren);
        if (w->software && !w->owns_surf && w->sdl_win) (void)SDL_UpdateWindowSurface(w->sdl_win);
    }
#endif
    if (ctx->kind != SLIME_DESKTOP_BACKEND_REPLAY && !(w->flags & SLIME_DESKTOP_FLAG_NO_VSYNC)) {
        uint64_t period_ns = (uint64_t)(1000000000.0 / (double)(w->refresh_hz > 1.0f ? w->refresh_hz : 60.0f));
        w->next_frame_ns += period_ns;
        uint64_t now = mono_now_ns();
        if (w->next_frame_ns > now) {
            sleep_until_ns(w->next_frame_ns);
        } else if (now - w->next_frame_ns > period_ns * 4u) {
            w->next_frame_ns = now;
        }
    }
    w->stats.frames_presented++;
    return SLIME_IO_OK;
}

/* ---------- Clipboard ---------- */

slime_io_err_t slime_desktop_clipboard_get(
    slime_desktop_v1_t *ctx, uint64_t win, char *dst, size_t cap, size_t *out_len
) {
    if (!ctx || !dst || cap == 0 || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    const char *src = ctx->clipboard ? ctx->clipboard : "";
    size_t n = ctx->clipboard_len;
#if defined(SLIME_HAS_SDL3)
    char *sdl_text = NULL;
    if (ctx->sdl_ready) {
        if (SDL_HasClipboardText()) {
            sdl_text = SDL_GetClipboardText();
            if (sdl_text) { src = sdl_text; n = strlen(sdl_text); }
        } else { src = ""; n = 0u; }
    }
#endif
    slime_io_err_t err = SLIME_IO_OK;
    if (!utf8_valid((const uint8_t *)src, n)) {
        err = SLIME_IO_ERR_INVALID_INPUT;
    } else if (n > (size_t)SLIME_DESKTOP_CLIPBOARD_MAX) {
        err = SLIME_IO_ERR_LIMIT_EXCEEDED;
    } else if (cap <= n) {
        err = SLIME_IO_ERR_LIMIT_EXCEEDED;
    } else {
        memcpy(dst, src, n);
        dst[n] = '\0';
    }
    *out_len = n;
#if defined(SLIME_HAS_SDL3)
    if (sdl_text) SDL_free(sdl_text);
#endif
    return err;
}

slime_io_err_t slime_desktop_clipboard_set(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t text_len
) {
    if (!ctx || (!text && text_len > 0)) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    if (text_len > (size_t)SLIME_DESKTOP_CLIPBOARD_MAX) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    if (!utf8_valid((const uint8_t *)(text ? text : ""), text_len)) return SLIME_IO_ERR_INVALID_INPUT;
    char *dup = (char *)malloc(text_len + 1u);
    if (!dup) return SLIME_IO_ERR_NO_SPACE;
    if (text_len > 0) memcpy(dup, text, text_len);
    dup[text_len] = '\0';
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) {
        if (text_len > 0 && memchr(text, '\0', text_len) != NULL) { free(dup); return SLIME_IO_ERR_INVALID_INPUT; }
        if (!SDL_SetClipboardText(dup)) { free(dup); return SLIME_IO_ERR_IO; }
    }
#endif
    free(ctx->clipboard);
    ctx->clipboard = dup;
    ctx->clipboard_len = text_len;
    return SLIME_IO_OK;
}
