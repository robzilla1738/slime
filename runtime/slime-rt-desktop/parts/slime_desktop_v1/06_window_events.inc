
/* ---------- Window Lifecycle & Events ---------- */

slime_io_err_t slime_desktop_open(
    slime_desktop_v1_t *ctx,
    const char *title_utf8,
    uint32_t width,
    uint32_t height,
    uint32_t flags,
    uint64_t *out_win
) {
    if (!ctx || !out_win || width == 0 || height == 0 || width > 16384u || height > 16384u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    uint32_t slot = MAX_WINDOWS;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->owns_macos_menu) {
        slime_menu_macos_clear();
        ctx->owns_macos_menu = 0;
    }
#endif
    for (uint32_t i = 0; i < MAX_WINDOWS; i++) {
        if (!ctx->wins[i].alive) { slot = i; break; }
    }
    if (slot == MAX_WINDOWS) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    win_slot_t *w = &ctx->wins[slot];
    uint32_t next_gen = w->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(w, 0, sizeof(*w));
    w->gen = next_gen;
    w->logical_w = width;
    w->logical_h = height;
    w->scale = 1.0f;
    w->pixel_w = width;
    w->pixel_h = height;
    w->refresh_hz = 60.0f;
    w->flags = (int)(flags | ctx->options);
    w->software = (w->flags & SLIME_DESKTOP_FLAG_SOFTWARE) != 0 ||
                  ctx->kind == SLIME_DESKTOP_BACKEND_HEADLESS ||
                  ctx->kind == SLIME_DESKTOP_BACKEND_REPLAY;

#if defined(SLIME_HAS_SDL3)
#if defined(_WIN32) && defined(SLIME_HAS_A11Y)
    int defer_show = 0;
#endif
    if (ctx->sdl_ready) {
        SDL_WindowFlags wf = 0;
        if (w->flags & SLIME_DESKTOP_FLAG_RESIZABLE) wf |= SDL_WINDOW_RESIZABLE;
        if (w->flags & SLIME_DESKTOP_FLAG_HIDPI)     wf |= SDL_WINDOW_HIGH_PIXEL_DENSITY;
        if (w->flags & SLIME_DESKTOP_FLAG_HIDDEN)    wf |= SDL_WINDOW_HIDDEN;
#if defined(_WIN32) && defined(SLIME_HAS_A11Y)
        /* AccessKit Win32 subclassing panics if attached after the HWND is shown. */
        defer_show = !(w->flags & SLIME_DESKTOP_FLAG_HIDDEN);
        if (defer_show) wf |= SDL_WINDOW_HIDDEN;
#endif
        w->sdl_win = SDL_CreateWindow(title_utf8 ? title_utf8 : "Slime", (int)width, (int)height, wf);
        if (!w->sdl_win) return SLIME_IO_ERR_IO;
        if (!w->software) {
            w->sdl_ren = SDL_CreateRenderer(w->sdl_win, NULL);
            if (!w->sdl_ren) w->software = 1;
        }
        if (w->software) {
            w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
            if (w->sdl_surf) w->sdl_ren = SDL_CreateSoftwareRenderer(w->sdl_surf);
            if (!w->sdl_ren) {
                SDL_DestroyWindow(w->sdl_win);
                w->sdl_win = NULL;
                return SLIME_IO_ERR_IO;
            }
        } else if (!(w->flags & SLIME_DESKTOP_FLAG_NO_VSYNC)) {
            (void)SDL_SetRenderVSync(w->sdl_ren, 1);
        }
        SDL_DisplayID did = SDL_GetDisplayForWindow(w->sdl_win);
        const SDL_DisplayMode *dm = did ? SDL_GetCurrentDisplayMode(did) : NULL;
        if (dm && dm->refresh_rate >= 24.0f && dm->refresh_rate <= 480.0f) {
            w->refresh_hz = dm->refresh_rate;
        }
        int lw = 0, lh = 0, pw = 0, ph = 0;
        SDL_GetWindowSize(w->sdl_win, &lw, &lh);
        SDL_GetWindowSizeInPixels(w->sdl_win, &pw, &ph);
        if (lw > 0 && lh > 0) { w->logical_w = (uint32_t)lw; w->logical_h = (uint32_t)lh; }
        if (pw > 0 && ph > 0) { w->pixel_w = (uint32_t)pw; w->pixel_h = (uint32_t)ph; }
        float sc = SDL_GetWindowDisplayScale(w->sdl_win);
        if (sc > 0.0f) w->scale = sc;
        (void)SDL_StartTextInput(w->sdl_win);
    }
#else
    (void)title_utf8;
#endif
    w->stats.software_renderer = w->software;
    w->last_frame_ns = mono_now_ns();
    w->next_frame_ns = w->last_frame_ns;
#if defined(SLIME_HAS_A11Y)
    if (slime_a11y_create(&w->a11y) == SLIME_IO_OK && w->a11y) {
        (void)slime_a11y_set_window_title(w->a11y, title_utf8 ? title_utf8 : "Slime");
        (void)slime_a11y_set_root_bounds(w->a11y, 0.0, 0.0, (double)w->logical_w, (double)w->logical_h);
#if defined(SLIME_HAS_SDL3) && defined(__linux__)
        if (w->sdl_win) (void)slime_a11y_attach_linux(w->a11y);
#elif defined(SLIME_HAS_SDL3) && defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
        if (w->sdl_win) {
            void *ns_win = SDL_GetPointerProperty(
                SDL_GetWindowProperties(w->sdl_win), SDL_PROP_WINDOW_COCOA_WINDOW_POINTER, NULL);
            if (ns_win) {
                const char *cls = slime_macos_window_class_if_needs_forwarder(ns_win);
                (void)slime_a11y_attach_macos_window(w->a11y, ns_win, cls);
            }
        }
#elif defined(SLIME_HAS_SDL3) && defined(_WIN32)
        if (w->sdl_win) {
            void *hwnd = SDL_GetPointerProperty(
                SDL_GetWindowProperties(w->sdl_win), SDL_PROP_WINDOW_WIN32_HWND_POINTER, NULL);
            if (hwnd) (void)slime_a11y_attach_windows_hwnd(w->a11y, hwnd);
        }
#endif
    }
#endif
#if defined(SLIME_HAS_SDL3) && defined(_WIN32) && defined(SLIME_HAS_A11Y)
    if (w->sdl_win && defer_show) {
        (void)SDL_ShowWindow(w->sdl_win);
    }
#endif
    w->alive = 1;
    *out_win = make_handle(slot, w->gen);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_close(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    for (uint32_t i = 0; i < MAX_IMAGES; i++) {
        if (w->images[i].alive) {
#if defined(SLIME_HAS_SDL3)
            if (w->images[i].tex) SDL_DestroyTexture(w->images[i].tex);
#endif
            free(w->images[i].rgba);
            w->images[i].alive = 0;
        }
    }
#if defined(SLIME_HAS_A11Y)
    if (w->a11y) {
        slime_a11y_destroy(w->a11y);
        w->a11y = NULL;
    }
#endif
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) (void)SDL_StopTextInput(w->sdl_win);
    if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
    if (w->owns_surf && w->sdl_surf) { SDL_DestroySurface(w->sdl_surf); }
    w->sdl_surf = NULL;
    w->owns_surf = 0;
    if (w->sdl_win) { SDL_DestroyWindow(w->sdl_win); w->sdl_win = NULL; }
#endif
    free(w->pending_drop_path);
    w->pending_drop_path = NULL;
    w->alive = 0;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_set_title(slime_desktop_v1_t *ctx, uint64_t win, const char *title_utf8) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !title_utf8) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) SDL_SetWindowTitle(w->sdl_win, title_utf8);
#endif
#if defined(SLIME_HAS_A11Y)
    if (w->a11y) (void)slime_a11y_set_window_title(w->a11y, title_utf8);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_get_size(
    const slime_desktop_v1_t *ctx,
    uint64_t win,
    uint32_t *out_logical_w,
    uint32_t *out_logical_h,
    uint32_t *out_pixel_w,
    uint32_t *out_pixel_h,
    float *out_scale
) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (out_logical_w) *out_logical_w = w->logical_w;
    if (out_logical_h) *out_logical_h = w->logical_h;
    if (out_pixel_w)   *out_pixel_w = w->pixel_w;
    if (out_pixel_h)   *out_pixel_h = w->pixel_h;
    if (out_scale)     *out_scale = w->scale;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_set_scale(slime_desktop_v1_t *ctx, uint64_t win, float scale) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (!(isfinite(scale) && scale >= 0.5f && scale <= 4.0f)) return SLIME_IO_ERR_INVALID_INPUT;
    w->scale = scale;
    w->pixel_w = (uint32_t)floorf((float)w->logical_w * scale + 0.5f);
    w->pixel_h = (uint32_t)floorf((float)w->logical_h * scale + 0.5f);
    if (w->pixel_w == 0) w->pixel_w = 1u;
    if (w->pixel_h == 0) w->pixel_h = 1u;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) {
        SDL_SetWindowSize(w->sdl_win, (int)w->pixel_w, (int)w->pixel_h);
        if (w->software) {
            if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
            if (w->owns_surf && w->sdl_surf) { SDL_DestroySurface(w->sdl_surf); }
            w->owns_surf = 0;
            w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
            if (!w->sdl_surf || (uint32_t)w->sdl_surf->w != w->pixel_w ||
                (uint32_t)w->sdl_surf->h != w->pixel_h) {
                /* Headless/WM-less X11 may defer resize; use exact physical offscreen surface. */
                w->sdl_surf = SDL_CreateSurface((int)w->pixel_w, (int)w->pixel_h, SDL_PIXELFORMAT_RGBA32);
                w->owns_surf = w->sdl_surf ? 1 : 0;
            }
            if (w->sdl_surf) w->sdl_ren = SDL_CreateSoftwareRenderer(w->sdl_surf);
        }
    }
#endif
#if defined(SLIME_HAS_A11Y)
    if (w->a11y) (void)slime_a11y_set_root_bounds(w->a11y, 0.0, 0.0, (double)w->logical_w, (double)w->logical_h);
#endif
    return SLIME_IO_OK;
}

float slime_desktop_get_refresh_hz(const slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    return w ? w->refresh_hz : 60.0f;
}

slime_io_err_t slime_desktop_get_stats(const slime_desktop_v1_t *ctx, uint64_t win, slime_desktop_stats_t *out_stats) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    if (!w || !out_stats) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    *out_stats = w->stats;
    out_stats->queue_depth = (uint32_t)ctx->q_len;
    out_stats->queue_capacity = SLIME_DESKTOP_QUEUE_MAX;
    out_stats->queue_high_water = ctx->q_high_water;
    out_stats->queue_coalesced = ctx->q_coalesced;
    out_stats->queue_rejected = ctx->q_rejected;
    out_stats->active_grants = grant_count_active(ctx);
    out_stats->has_recovery = ctx->has_recovery ? 1u : 0u;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_next_event(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int32_t timeout_ms,
    slime_desktop_event_t *out_ev
) {
    if (!ctx || !out_ev) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    memset(out_ev, 0, sizeof(*out_ev));
    free(w->pending_drop_path);
    w->pending_drop_path = NULL;
    if (queue_pop(ctx, out_ev)) {
        w->stats.events_delivered++;
        record_event_if_on(ctx, out_ev);
        return SLIME_IO_OK;
    }
    if (ctx->replay_ev_pos < ctx->replay_ev_len) {
        *out_ev = ctx->replay_evs[ctx->replay_ev_pos++];
        w->stats.events_delivered++;
        record_event_if_on(ctx, out_ev);
        return SLIME_IO_OK;
    }
#if defined(SLIME_HAS_A11Y)
    if (w->a11y && slime_a11y_pop_action(w->a11y, out_ev)) {
        w->stats.events_delivered++;
        record_event_if_on(ctx, out_ev);
        return SLIME_IO_OK;
    }
#endif
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) {
        SDL_Event sev;
        int got = 0;
        if (timeout_ms == 0) {
            got = SDL_PollEvent(&sev) ? 1 : 0;
        } else if (timeout_ms < 0) {
            got = SDL_WaitEvent(&sev) ? 1 : 0;
        } else {
            got = SDL_WaitEventTimeout(&sev, timeout_ms) ? 1 : 0;
        }
        while (got) {
            translate_sdl_event(ctx, w, &sev, out_ev);
            if (sev.type == SDL_EVENT_TEXT_INPUT && sev.text.text && sev.text.text[out_ev->text_len]) {
                slime_io_err_t err = queue_text_tail(ctx, out_ev, sev.text.text + out_ev->text_len);
                if (err != SLIME_IO_OK) return err;
            }
            if (out_ev->kind != SLIME_DESKTOP_EV_NONE) {
                w->stats.events_delivered++;
                record_event_if_on(ctx, out_ev);
                return SLIME_IO_OK;
            }
            got = SDL_PollEvent(&sev) ? 1 : 0;
        }
    }
#else
    (void)timeout_ms;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_text_input_start(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w_rect, float h_rect
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) {
        SDL_Rect r = {(int)x, (int)y, (int)w_rect, (int)h_rect};
        (void)SDL_SetTextInputArea(w->sdl_win, &r, 0);
        if (!SDL_TextInputActive(w->sdl_win) && !SDL_StartTextInput(w->sdl_win)) {
            return SLIME_IO_ERR_IO;
        }
    }
#else
    (void)x; (void)y; (void)w_rect; (void)h_rect;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_text_input_stop(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) (void)SDL_StopTextInput(w->sdl_win);
#endif
    return SLIME_IO_OK;
}
