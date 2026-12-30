
/* ---------- SDL3 / SDL3_ttf helpers ---------- */

#if defined(SLIME_HAS_SDL3_TTF)
static int has_rtl_codepoint(const char *s, size_t n) {
    for (size_t i = 0; i + 1 < n; i++) {
        uint8_t b0 = (uint8_t)s[i], b1 = (uint8_t)s[i + 1];
        if ((b0 == 0xD8u || b0 == 0xD9u || b0 == 0xDAu || b0 == 0xDBu) && (b1 & 0xC0u) == 0x80u) {
            return 1; /* U+0600..U+06FF Arabic */
        }
    }
    return 0;
}

static TTF_Font *open_fallback(const char *path, float ptsize) {
    return path ? TTF_OpenFont(path, ptsize) : NULL;
}

static font_entry_t *get_font(slime_desktop_v1_t *ctx, float font_px, float scale, uint32_t flags) {
    if (!ctx->ttf_ready) {
        if (!TTF_Init()) return NULL;
        ctx->ttf_ready = 1;
    }
    float phys = font_px * scale;
    if (phys < 4.0f) phys = 4.0f;
    int q = (int)(phys * 2.0f + 0.5f);
    int rtl = (flags & SLIME_DESKTOP_TEXT_RTL) != 0;
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].phys_px_q == q && ctx->fonts[i].rtl == rtl) {
            return &ctx->fonts[i];
        }
    }
    if (ctx->font_count >= MAX_FONTS) return &ctx->fonts[0];
    TTF_Font *primary = NULL;
    if (ctx->font_mem && ctx->font_mem_len > 0) {
        SDL_IOStream *io = SDL_IOFromConstMem(ctx->font_mem, ctx->font_mem_len);
        if (io) primary = TTF_OpenFontIO(io, true, phys);
    }
    if (!primary) primary = TTF_OpenFont("runtime/slime-rt-desktop/fonts/DejaVuSans.ttf", phys);
    if (!primary) primary = TTF_OpenFont("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", phys);
    if (!primary) primary = TTF_OpenFont("/System/Library/Fonts/Supplemental/Arial.ttf", phys);
    if (!primary) primary = TTF_OpenFont("C:\\Windows\\Fonts\\segoeui.ttf", phys);
    if (!primary) return NULL;
    if (rtl) (void)TTF_SetFontDirection(primary, TTF_DIRECTION_RTL);

    font_entry_t *e = &ctx->fonts[ctx->font_count++];
    memset(e, 0, sizeof(*e));
    e->phys_px_q = q;
    e->rtl = rtl;
    e->primary = primary;
#if defined(__APPLE__)
    e->fb_arabic = open_fallback("/System/Library/Fonts/GeezaPro.ttc", phys);
    e->fb_cjk = open_fallback("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", phys);
    e->fb_emoji = open_fallback("/System/Library/Fonts/Apple Color Emoji.ttc", phys);
#elif defined(_WIN32)
    e->fb_arabic = open_fallback("C:\\Windows\\Fonts\\arial.ttf", phys);
    e->fb_cjk = open_fallback("C:\\Windows\\Fonts\\meiryo.ttc", phys);
    e->fb_emoji = open_fallback("C:\\Windows\\Fonts\\seguiemj.ttf", phys);
#else
    e->fb_arabic = open_fallback("/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf", phys);
    e->fb_cjk = open_fallback("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", phys);
    e->fb_emoji = open_fallback("/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf", phys);
#endif
    if (e->fb_arabic) (void)TTF_AddFallbackFont(primary, e->fb_arabic);
    if (e->fb_cjk) (void)TTF_AddFallbackFont(primary, e->fb_cjk);
    if (e->fb_emoji) (void)TTF_AddFallbackFont(primary, e->fb_emoji);
    return e;
}
#endif

#if defined(SLIME_HAS_SDL3)
static uint32_t sdl_mods(SDL_Keymod m) {
    uint32_t out = 0;
    if (m & SDL_KMOD_SHIFT) out |= SLIME_DESKTOP_MOD_SHIFT;
    if (m & SDL_KMOD_CTRL)  out |= SLIME_DESKTOP_MOD_CTRL;
    if (m & SDL_KMOD_ALT)   out |= SLIME_DESKTOP_MOD_ALT;
    if (m & SDL_KMOD_GUI)   out |= SLIME_DESKTOP_MOD_GUI;
    return out;
}

static size_t utf8_event_len(const char *s, size_t n) {
    if (n < SLIME_DESKTOP_TEXT_MAX) return n;
    n = SLIME_DESKTOP_TEXT_MAX - 1u;
    while (n > 0 && (((uint8_t)s[n]) & 0xC0u) == 0x80u) {
        n--;
    }
    return n;
}

/* A committed string can exceed the fixed v1 event payload. Copy it before
 * polling SDL again, keeping each queued record independently valid UTF-8. */
static slime_io_err_t queue_text_tail(
    slime_desktop_v1_t *ctx, const slime_desktop_event_t *first, const char *tail
) {
    size_t remaining = strlen(tail);
    size_t queued = ctx->q_len;
    while (remaining > 0u) {
        size_t n = utf8_event_len(tail, remaining);
        slime_desktop_event_t chunk = *first;
        memset(chunk.text, 0, sizeof(chunk.text));
        memcpy(chunk.text, tail, n);
        chunk.text_len = (uint32_t)n;
        if (n == 0u || queue_push(ctx, &chunk) != 0) {
            ctx->q_len = queued;
            return n == 0u ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_NO_SPACE;
        }
        remaining -= n;
        tail += n;
    }
    return SLIME_IO_OK;
}

static void translate_sdl_event(win_slot_t *w, const SDL_Event *sev, slime_desktop_event_t *out) {
    memset(out, 0, sizeof(*out));
    out->scale = w->scale;
    out->width = w->logical_w;
    out->height = w->logical_h;
    out->pixel_w = w->pixel_w;
    out->pixel_h = w->pixel_h;
    switch (sev->type) {
        case SDL_EVENT_QUIT:
        case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
            out->kind = SLIME_DESKTOP_EV_CLOSE;
            break;
        case SDL_EVENT_KEY_DOWN:
            out->kind = SLIME_DESKTOP_EV_KEY_DOWN;
            out->keycode = (uint32_t)sev->key.key;
            out->scancode = (uint32_t)sev->key.scancode;
            out->modifiers = sdl_mods(sev->key.mod);
            out->repeat = sev->key.repeat ? 1u : 0u;
            w->stats.key_events++;
            break;
        case SDL_EVENT_KEY_UP:
            out->kind = SLIME_DESKTOP_EV_KEY_UP;
            out->keycode = (uint32_t)sev->key.key;
            out->scancode = (uint32_t)sev->key.scancode;
            out->modifiers = sdl_mods(sev->key.mod);
            w->stats.key_events++;
            break;
        case SDL_EVENT_TEXT_INPUT:
            out->kind = SLIME_DESKTOP_EV_TEXT_INPUT;
            if (sev->text.text) {
                size_t n = utf8_event_len(sev->text.text, strlen(sev->text.text));
                copy_str(out->text, sizeof(out->text), sev->text.text, n);
                out->text_len = (uint32_t)n;
            }
            w->stats.text_events++;
            break;
        case SDL_EVENT_TEXT_EDITING:
            out->kind = SLIME_DESKTOP_EV_TEXT_EDITING;
            out->sel_start = sev->edit.start;
            out->sel_len = sev->edit.length;
            if (sev->edit.text) {
                size_t n = utf8_event_len(sev->edit.text, strlen(sev->edit.text));
                copy_str(out->text, sizeof(out->text), sev->edit.text, n);
                out->text_len = (uint32_t)n;
            }
            w->stats.text_events++;
            break;
        case SDL_EVENT_MOUSE_MOTION:
            out->kind = SLIME_DESKTOP_EV_MOUSE_MOVE;
            out->x = sev->motion.x;
            out->y = sev->motion.y;
            out->dx = sev->motion.xrel;
            out->dy = sev->motion.yrel;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_BUTTON_DOWN:
            out->kind = SLIME_DESKTOP_EV_MOUSE_DOWN;
            out->x = sev->button.x;
            out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_BUTTON_UP:
            out->kind = SLIME_DESKTOP_EV_MOUSE_UP;
            out->x = sev->button.x;
            out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_WHEEL:
            out->kind = SLIME_DESKTOP_EV_MOUSE_WHEEL;
            out->dx = sev->wheel.x;
            out->dy = sev->wheel.y;
            out->x = sev->wheel.mouse_x;
            out->y = sev->wheel.mouse_y;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_WINDOW_RESIZED:
        case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED: {
            int lw = 0, lh = 0, pw = 0, ph = 0;
            SDL_GetWindowSize(w->sdl_win, &lw, &lh);
            SDL_GetWindowSizeInPixels(w->sdl_win, &pw, &ph);
            if (lw > 0 && lh > 0) { w->logical_w = (uint32_t)lw; w->logical_h = (uint32_t)lh; }
            if (pw > 0 && ph > 0) { w->pixel_w = (uint32_t)pw; w->pixel_h = (uint32_t)ph; }
            if (w->software && w->sdl_surf &&
                ((uint32_t)w->sdl_surf->w != w->pixel_w || (uint32_t)w->sdl_surf->h != w->pixel_h)) {
                if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
                if (w->owns_surf) {
                    SDL_DestroySurface(w->sdl_surf);
                    w->owns_surf = 0;
                }
                w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
                w->sdl_ren = w->sdl_surf ? SDL_CreateSoftwareRenderer(w->sdl_surf) : NULL;
            }
            out->kind = SLIME_DESKTOP_EV_RESIZE;
            out->width = w->logical_w;
            out->height = w->logical_h;
            out->pixel_w = w->pixel_w;
            out->pixel_h = w->pixel_h;
            w->stats.resize_events++;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) {
                (void)slime_a11y_set_root_bounds(w->a11y, 0.0, 0.0, (double)w->logical_w, (double)w->logical_h);
            }
#endif
            break;
        }
        case SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED: {
            float sc = SDL_GetWindowDisplayScale(w->sdl_win);
            if (sc > 0.0f) w->scale = sc;
            out->kind = SLIME_DESKTOP_EV_SCALE;
            out->scale = w->scale;
            break;
        }
        case SDL_EVENT_WINDOW_FOCUS_GAINED:
            out->kind = SLIME_DESKTOP_EV_FOCUS_GAINED;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) (void)slime_a11y_set_focus_state(w->a11y, 1);
#endif
            break;
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            out->kind = SLIME_DESKTOP_EV_FOCUS_LOST;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) (void)slime_a11y_set_focus_state(w->a11y, 0);
#endif
            break;
        case SDL_EVENT_CLIPBOARD_UPDATE:
            out->kind = SLIME_DESKTOP_EV_CLIPBOARD;
            break;
        case SDL_EVENT_DROP_FILE:
            out->kind = SLIME_DESKTOP_EV_DROP_FILE;
            if (sev->drop.data) {
                const char *base = strrchr(sev->drop.data, '/');
                base = base ? base + 1 : sev->drop.data;
                size_t n = strlen(base);
                if (n >= SLIME_DESKTOP_TEXT_MAX) n = SLIME_DESKTOP_TEXT_MAX - 1u;
                copy_str(out->text, sizeof(out->text), base, n);
                out->text_len = (uint32_t)n;
            }
            break;
        default:
            out->kind = SLIME_DESKTOP_EV_NONE;
            break;
    }
}

typedef struct {
    _Atomic int refs;
    _Atomic int done;
    _Atomic int ok;
    char       *path;
} dialog_state_t;

static void dialog_state_release(dialog_state_t *st) {
    if (atomic_fetch_sub_explicit(&st->refs, 1, memory_order_acq_rel) == 1) {
        free(st->path);
        free(st);
    }
}

static void SDLCALL dialog_cb(void *userdata, const char *const *filelist, int filter) {
    (void)filter;
    dialog_state_t *st = (dialog_state_t *)userdata;
    if (filelist && filelist[0] && filelist[0][0]) {
        size_t n = strlen(filelist[0]);
        char *dup = (char *)malloc(n + 1u);
        if (dup) {
            memcpy(dup, filelist[0], n + 1u);
            st->path = dup;
            atomic_store_explicit(&st->ok, 1, memory_order_release);
        }
    }
    atomic_store_explicit(&st->done, 1, memory_order_release);
    dialog_state_release(st);
}

static void sdl_apply_clip(win_slot_t *w) {
    if (!w->sdl_ren) return;
    if (w->clip_depth == 0) {
        SDL_SetRenderClipRect(w->sdl_ren, NULL);
    } else {
        clip_rect_t c = w->clips[w->clip_depth - 1u];
        SDL_Rect r = {c.x, c.y, c.w, c.h};
        SDL_SetRenderClipRect(w->sdl_ren, &r);
    }
}

static void sdl_fill_rect(win_slot_t *w, float x, float y, float rw, float rh, float rad, slime_rgba_t c) {
    float s = w->scale;
    SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
    SDL_SetRenderDrawColor(w->sdl_ren, c.r, c.g, c.b, c.a);
    SDL_FRect r = {x * s, y * s, rw * s, rh * s};
    if (rad <= 0.5f) {
        SDL_RenderFillRect(w->sdl_ren, &r);
        return;
    }
    /* Rounded rect fallback: crisp center strips + corner circles via triangles. */
    float pr = rad * s;
    if (pr > r.w * 0.5f) pr = r.w * 0.5f;
    if (pr > r.h * 0.5f) pr = r.h * 0.5f;
    SDL_FRect mid = {r.x, r.y + pr, r.w, r.h - 2.0f * pr};
    SDL_FRect top = {r.x + pr, r.y, r.w - 2.0f * pr, pr};
    SDL_FRect bot = {r.x + pr, r.y + r.h - pr, r.w - 2.0f * pr, pr};
    SDL_RenderFillRect(w->sdl_ren, &mid);
    SDL_RenderFillRect(w->sdl_ren, &top);
    SDL_RenderFillRect(w->sdl_ren, &bot);
    float cx[4] = {r.x + pr, r.x + r.w - pr, r.x + r.w - pr, r.x + pr};
    float cy[4] = {r.y + pr, r.y + pr, r.y + r.h - pr, r.y + r.h - pr};
    float a0[4] = {3.14159265f, 4.71238898f, 0.0f, 1.57079633f};
    SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
    const int segs = 8;
    SDL_Vertex verts[1 + 8 + 1];
    int idx[8 * 3];
    for (int corner = 0; corner < 4; corner++) {
        verts[0].position.x = cx[corner];
        verts[0].position.y = cy[corner];
        verts[0].color = fc;
        verts[0].tex_coord.x = 0.0f;
        verts[0].tex_coord.y = 0.0f;
        for (int i = 0; i <= segs; i++) {
            float ang = a0[corner] + (1.57079633f * (float)i) / (float)segs;
            verts[1 + i].position.x = cx[corner] + cosf(ang) * pr;
            verts[1 + i].position.y = cy[corner] + sinf(ang) * pr;
            verts[1 + i].color = fc;
            verts[1 + i].tex_coord.x = 0.0f;
            verts[1 + i].tex_coord.y = 0.0f;
        }
        for (int i = 0; i < segs; i++) {
            idx[i * 3 + 0] = 0;
            idx[i * 3 + 1] = 1 + i;
            idx[i * 3 + 2] = 2 + i;
        }
        SDL_RenderGeometry(w->sdl_ren, NULL, verts, segs + 2, idx, segs * 3);
    }
}
#endif
