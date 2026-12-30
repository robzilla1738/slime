/* ---------- Public API: Lifecycle ---------- */

slime_io_err_t slime_desktop_create_denied(slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_DENIED;
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_headless(uint32_t options, slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_HEADLESS;
    c->options = options;
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_replay(
    const uint8_t *record_bytes,
    size_t record_len,
    slime_desktop_v1_t **out_ctx
) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_REPLAY;
    if (record_bytes && record_len > 0) {
        if (record_len < 12u) { free(c); return SLIME_IO_ERR_INVALID_INPUT; }
        uint32_t magic = 0, ver = 0, csum = 0;
        memcpy(&magic, record_bytes, 4);
        memcpy(&ver, record_bytes + 4, 4);
        memcpy(&csum, record_bytes + record_len - 4, 4);
        if (magic != SLIME_DESKTOP_RECORD_MAGIC || ver != SLIME_DESKTOP_V1_ABI_VERSION) {
            free(c);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        size_t body = record_len - 12u;
        if (fnv1a_32(record_bytes + 8, body) != csum || (body % sizeof(slime_desktop_event_t)) != 0) {
            free(c);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        size_t count = body / sizeof(slime_desktop_event_t);
        for (size_t i = 0; i < count; i++) {
            slime_desktop_event_t ev;
            memcpy(&ev, record_bytes + 8 + i * sizeof(ev), sizeof(ev));
            if (ev.text_len >= SLIME_DESKTOP_TEXT_MAX) {
                slime_desktop_destroy(c);
                return SLIME_IO_ERR_INVALID_INPUT;
            }
            ev.text[ev.text_len] = '\0';
            if (queue_push(c, &ev) != 0) { slime_desktop_destroy(c); return SLIME_IO_ERR_NO_SPACE; }
        }
    }
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_sdl(uint32_t options, slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
#if !defined(SLIME_HAS_SDL3)
    (void)options;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#else
    if ((options & SLIME_DESKTOP_FLAG_PREFER_WL) && !getenv("SDL_VIDEO_DRIVER")) {
        SDL_SetHint(SDL_HINT_VIDEO_DRIVER, "wayland,x11");
    } else if ((options & SLIME_DESKTOP_FLAG_PREFER_X11) && !getenv("SDL_VIDEO_DRIVER")) {
        SDL_SetHint(SDL_HINT_VIDEO_DRIVER, "x11,wayland");
    }
    if (!SDL_Init(SDL_INIT_VIDEO)) {
        return SLIME_IO_ERR_IO;
    }
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) { SDL_Quit(); return SLIME_IO_ERR_NO_SPACE; }
    c->sdl_ready = 1;
    c->options = options;
    const char *drv = SDL_GetCurrentVideoDriver();
    if (drv && strcmp(drv, "wayland") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_WAYLAND;
    else if (drv && strcmp(drv, "x11") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_X11;
    else if (drv && strcmp(drv, "cocoa") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_COCOA;
    else if (drv && strcmp(drv, "windows") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_WIN32;
    else c->kind = SLIME_DESKTOP_BACKEND_SDL_X11;
    *out_ctx = c;
    return SLIME_IO_OK;
#endif
}

void slime_desktop_destroy(slime_desktop_v1_t *ctx) {
    if (!ctx) return;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->owns_macos_menu) {
        slime_menu_macos_clear();
        ctx->owns_macos_menu = 0;
    }
#endif
    for (uint32_t i = 0; i < MAX_WINDOWS; i++) {
        if (ctx->wins[i].alive) {
            (void)slime_desktop_close(ctx, make_handle(i, ctx->wins[i].gen));
        }
        free(ctx->wins[i].fb);
    }
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (ctx->files[i].alive) {
            file_slot_t *f = &ctx->files[i];
            if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
            if (f->is_save && f->save_started && f->tmp_path) {
                (void)SLIME_UNLINK(f->tmp_path);
            }
            free(f->tmp_path);
            free(f->pending);
            free(f->path);
            free(f->mem);
            free(f->name);
            memset(f, 0, sizeof(*f));
        }
    }
#if defined(SLIME_HAS_SDL3_TTF)
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].primary) TTF_CloseFont(ctx->fonts[i].primary);
        if (ctx->fonts[i].fb_arabic) TTF_CloseFont(ctx->fonts[i].fb_arabic);
        if (ctx->fonts[i].fb_cjk) TTF_CloseFont(ctx->fonts[i].fb_cjk);
        if (ctx->fonts[i].fb_emoji) TTF_CloseFont(ctx->fonts[i].fb_emoji);
    }
    if (ctx->ttf_ready) TTF_Quit();
#endif
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) SDL_Quit();
#endif
    free(ctx->rec_buf);
    free(ctx->queue);
    free(ctx->clipboard);
    free(ctx->replay_open_name);
    free(ctx->replay_open_data);
    free(ctx->replay_save_name);
    free(ctx->replay_save_data);
    free(ctx->font_mem);
    free(ctx);
}

slime_desktop_backend_t slime_desktop_backend_kind(const slime_desktop_v1_t *ctx) {
    return ctx ? ctx->kind : SLIME_DESKTOP_BACKEND_DENIED;
}

const char *slime_desktop_backend_name(const slime_desktop_v1_t *ctx) {
    if (!ctx) return "denied";
    switch (ctx->kind) {
        case SLIME_DESKTOP_BACKEND_DENIED:      return "denied";
        case SLIME_DESKTOP_BACKEND_HEADLESS:    return "headless";
        case SLIME_DESKTOP_BACKEND_REPLAY:      return "replay";
        case SLIME_DESKTOP_BACKEND_SDL_WAYLAND: return "sdl-wayland";
        case SLIME_DESKTOP_BACKEND_SDL_X11:     return "sdl-x11";
        case SLIME_DESKTOP_BACKEND_SDL_COCOA:   return "sdl-cocoa";
        case SLIME_DESKTOP_BACKEND_SDL_WIN32:   return "sdl-win32";
    }
    return "unknown";
}

int slime_desktop_is_software(const slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    return w ? w->software : 1;
}

/* ---------- Recording & Replay ---------- */

slime_io_err_t slime_desktop_record_start(slime_desktop_v1_t *ctx) {
    if (!ctx) return SLIME_IO_ERR_INVALID_INPUT;
    ctx->rec_len = 0;
    ctx->recording = 1;
    uint32_t magic = SLIME_DESKTOP_RECORD_MAGIC;
    uint32_t ver = SLIME_DESKTOP_V1_ABI_VERSION;
    if (rec_append(ctx, (const uint8_t *)&magic, 4) != 0 ||
        rec_append(ctx, (const uint8_t *)&ver, 4) != 0) {
        ctx->recording = 0;
        return SLIME_IO_ERR_NO_SPACE;
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_record_stop(slime_desktop_v1_t *ctx) {
    if (!ctx || !ctx->recording) return SLIME_IO_ERR_INVALID_INPUT;
    uint32_t csum = fnv1a_32(ctx->rec_buf + 8, ctx->rec_len - 8);
    int rc = rec_append(ctx, (const uint8_t *)&csum, 4);
    ctx->recording = 0;
    return rc == 0 ? SLIME_IO_OK : SLIME_IO_ERR_NO_SPACE;
}

slime_io_err_t slime_desktop_record_bytes(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!ctx || !out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = ctx->rec_buf;
    *out_len = ctx->rec_len;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_push_event(
    slime_desktop_v1_t *ctx,
    const slime_desktop_event_t *ev
) {
    if (!ctx || !ev) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    return queue_push(ctx, ev) == 0 ? SLIME_IO_OK : SLIME_IO_ERR_NO_SPACE;
}

slime_io_err_t slime_desktop_replay_queue_open_file(
    slime_desktop_v1_t *ctx,
    const char *display_name,
    const uint8_t *data,
    size_t len
) {
    if (!ctx || !display_name) return SLIME_IO_ERR_INVALID_INPUT;
    char *nm = dup_cstr(display_name);
    if (!nm) return SLIME_IO_ERR_NO_SPACE;
    free(ctx->replay_open_data);
    ctx->replay_open_data = NULL;
    ctx->replay_open_len = 0;
    if (data && len > 0) {
        ctx->replay_open_data = (uint8_t *)malloc(len);
        if (!ctx->replay_open_data) { free(nm); return SLIME_IO_ERR_NO_SPACE; }
        memcpy(ctx->replay_open_data, data, len);
        ctx->replay_open_len = len;
    }
    free(ctx->replay_open_name);
    ctx->replay_open_name = nm;
    ctx->has_replay_open = 1;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_queue_save_file(
    slime_desktop_v1_t *ctx,
    const char *display_name
) {
    if (!ctx || !display_name) return SLIME_IO_ERR_INVALID_INPUT;
    char *nm = dup_cstr(display_name);
    if (!nm) return SLIME_IO_ERR_NO_SPACE;
    free(ctx->replay_save_name);
    ctx->replay_save_name = nm;
    ctx->has_replay_save = 1;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_last_saved(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!ctx || !out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = ctx->replay_save_data;
    *out_len = ctx->replay_save_len;
    return SLIME_IO_OK;
}

