
/* ---------- SDL3 / SDL3_ttf helpers ---------- */

#if defined(SLIME_HAS_SDL3_TTF)
static uint32_t utf8_decode(const char *s, size_t n, size_t *step) {
    uint8_t b0 = (uint8_t)s[0];
    if (b0 < 0x80u) { *step = 1u; return b0; }
    if ((b0 & 0xE0u) == 0xC0u && n >= 2u && ((uint8_t)s[1] & 0xC0u) == 0x80u) {
        *step = 2u;
        return ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)((uint8_t)s[1] & 0x3Fu);
    }
    if ((b0 & 0xF0u) == 0xE0u && n >= 3u &&
        ((uint8_t)s[1] & 0xC0u) == 0x80u && ((uint8_t)s[2] & 0xC0u) == 0x80u) {
        *step = 3u;
        return ((uint32_t)(b0 & 0x0Fu) << 12) |
               ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 6) |
               (uint32_t)((uint8_t)s[2] & 0x3Fu);
    }
    if ((b0 & 0xF8u) == 0xF0u && n >= 4u &&
        ((uint8_t)s[1] & 0xC0u) == 0x80u && ((uint8_t)s[2] & 0xC0u) == 0x80u &&
        ((uint8_t)s[3] & 0xC0u) == 0x80u) {
        *step = 4u;
        return ((uint32_t)(b0 & 0x07u) << 18) |
               ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 12) |
               ((uint32_t)((uint8_t)s[2] & 0x3Fu) << 6) |
               (uint32_t)((uint8_t)s[3] & 0x3Fu);
    }
    *step = 1u;
    return 0xFFFDu;
}

static int is_rtl_cp(uint32_t cp) {
    return (cp >= 0x0590u && cp <= 0x07BFu) || (cp >= 0x08A0u && cp <= 0x08FFu) ||
           (cp >= 0xFB1Du && cp <= 0xFDFFu) || (cp >= 0xFE70u && cp <= 0xFEFFu) ||
           (cp >= 0x10800u && cp <= 0x10FFFu) || (cp >= 0x1E800u && cp <= 0x1EFFFu);
}

static int has_rtl_codepoint(const char *s, size_t n) {
    for (size_t i = 0, step = 1u; i < n; i += step) {
        if (is_rtl_cp(utf8_decode(s + i, n - i, &step))) return 1;
    }
    return 0;
}

static TTF_Font *open_first_fallback(const char *const *paths, size_t n, float ptsize) {
    for (size_t i = 0; i < n; i++) {
        TTF_Font *f = paths[i] ? TTF_OpenFont(paths[i], ptsize) : NULL;
        if (f) return f;
    }
    return NULL;
}

static void close_font_entry(font_entry_t *e) {
    if (e->primary) TTF_CloseFont(e->primary);
    if (e->fb_arabic) TTF_CloseFont(e->fb_arabic);
    if (e->fb_cjk) TTF_CloseFont(e->fb_cjk);
    if (e->fb_emoji) TTF_CloseFont(e->fb_emoji);
    memset(e, 0, sizeof(*e));
}

static font_entry_t *get_font(slime_desktop_v1_t *ctx, float font_px, float scale, uint32_t flags) {
    if (!ctx->ttf_ready) { if (!TTF_Init()) return NULL; ctx->ttf_ready = 1; }
    float phys = font_px * scale;
    if (phys < 4.0f) phys = 4.0f;
    int q = (int)(phys * 2.0f + 0.5f);
    int rtl = (flags & SLIME_DESKTOP_TEXT_RTL) != 0;
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].phys_px_q == q && ctx->fonts[i].rtl == rtl) return &ctx->fonts[i];
    }
    if (ctx->font_count >= MAX_FONTS) {
        close_font_entry(&ctx->fonts[0]);
        memmove(&ctx->fonts[0], &ctx->fonts[1], (MAX_FONTS - 1u) * sizeof(ctx->fonts[0]));
        ctx->font_count = MAX_FONTS - 1u;
    }
    TTF_Font *primary = NULL;
    if (ctx->font_mem && ctx->font_mem_len > 0) {
        SDL_IOStream *io = SDL_IOFromConstMem(ctx->font_mem, ctx->font_mem_len);
        if (io) primary = TTF_OpenFontIO(io, true, phys);
    }
    static const char *const k_primary[] = {
        "runtime/slime-rt-desktop/fonts/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf"
    };
    if (!primary) primary = open_first_fallback(k_primary, sizeof(k_primary) / sizeof(k_primary[0]), phys);
    if (!primary) return NULL;
    if (rtl) (void)TTF_SetFontDirection(primary, TTF_DIRECTION_RTL);
    font_entry_t *e = &ctx->fonts[ctx->font_count++];
    memset(e, 0, sizeof(*e));
    e->phys_px_q = q; e->rtl = rtl; e->primary = primary;
#if defined(__APPLE__)
    static const char *const k_ar[] = {"/System/Library/Fonts/GeezaPro.ttc"};
    static const char *const k_cjk[] = {"/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", "/System/Library/Fonts/PingFang.ttc", "/System/Library/Fonts/STHeiti Light.ttc"};
    static const char *const k_em[] = {"/System/Library/Fonts/Apple Color Emoji.ttc"};
#elif defined(_WIN32)
    static const char *const k_ar[] = {"C:\\Windows\\Fonts\\arial.ttf"};
    static const char *const k_cjk[] = {"C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\meiryo.ttc"};
    static const char *const k_em[] = {"C:\\Windows\\Fonts\\seguiemj.ttf"};
#else
    static const char *const k_ar[] = {"/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf"};
    static const char *const k_cjk[] = {"/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc"};
    static const char *const k_em[] = {"/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf"};
#endif
    e->fb_arabic = open_first_fallback(k_ar, sizeof(k_ar) / sizeof(k_ar[0]), phys);
    e->fb_cjk = open_first_fallback(k_cjk, sizeof(k_cjk) / sizeof(k_cjk[0]), phys);
    e->fb_emoji = open_first_fallback(k_em, sizeof(k_em) / sizeof(k_em[0]), phys);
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

/* Pre-checks bounded queue capacity before pushing any UTF-8 tail chunk. */
static slime_io_err_t queue_text_tail(
    slime_desktop_v1_t *ctx, const slime_desktop_event_t *first, const char *tail
) {
    size_t remaining = strlen(tail), chunks = 0u;
    const char *scan = tail;
    char tmp[SLIME_DESKTOP_TEXT_MAX];
    while (remaining > 0u) {
        size_t n = copy_str_utf8(tmp, sizeof(tmp), scan, remaining);
        if (n == 0u) return SLIME_IO_ERR_INVALID_INPUT;
        chunks++; remaining -= n; scan += n;
    }
    if (!queue_room(ctx, chunks)) { ctx->q_rejected++; return SLIME_IO_ERR_LIMIT_EXCEEDED; }
    remaining = strlen(tail);
    size_t queued = ctx->q_len;
    while (remaining > 0u) {
        slime_desktop_event_t chunk = *first;
        size_t n = copy_str_utf8(chunk.text, sizeof(chunk.text), tail, remaining);
        chunk.text_len = (uint32_t)n;
        int rc = (n == 0u) ? -1 : queue_push(ctx, &chunk);
        if (rc != 0) {
            ctx->q_len = queued;
            return n == 0u ? SLIME_IO_ERR_INVALID_INPUT : (rc == -2 ? SLIME_IO_ERR_LIMIT_EXCEEDED : SLIME_IO_ERR_NO_SPACE);
        }
        remaining -= n; tail += n;
    }
    return SLIME_IO_OK;
}

static void translate_sdl_event(slime_desktop_v1_t *ctx, win_slot_t *w, const SDL_Event *sev, slime_desktop_event_t *out) {
    (void)ctx;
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
                out->text_len = (uint32_t)copy_str_utf8(out->text, sizeof(out->text), sev->text.text, strlen(sev->text.text));
            }
            w->stats.text_events++;
            break;
        case SDL_EVENT_TEXT_EDITING:
            out->kind = SLIME_DESKTOP_EV_TEXT_EDITING;
            out->sel_start = sev->edit.start;
            out->sel_len = sev->edit.length;
            if (sev->edit.text) {
                out->text_len = (uint32_t)copy_str_utf8(out->text, sizeof(out->text), sev->edit.text, strlen(sev->edit.text));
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
            out->x = sev->button.x; out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            out->modifiers = sdl_mods(SDL_GetModState());
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_BUTTON_UP:
            out->kind = SLIME_DESKTOP_EV_MOUSE_UP;
            out->x = sev->button.x; out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            out->modifiers = sdl_mods(SDL_GetModState());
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
            if (sev->drop.data && sev->drop.data[0]) {
                free(w->pending_drop_path);
                w->pending_drop_path = dup_cstr(sev->drop.data);
                const char *base = path_basename(sev->drop.data);
                out->text_len = (uint32_t)copy_str_utf8(out->text, sizeof(out->text), base, strlen(base));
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

static void sdl_fill_fan(
    SDL_Renderer *ren, float cx, float cy, float r, float a0, float sweep, int segs, SDL_FColor fc
) {
    SDL_Vertex verts[22];
    int idx[20 * 3];
    verts[0] = (SDL_Vertex){{cx, cy}, fc, {0.0f, 0.0f}};
    for (int i = 0; i <= segs; i++) {
        float ang = a0 + (sweep * (float)i) / (float)segs;
        verts[1 + i] = (SDL_Vertex){{cx + cosf(ang) * r, cy + sinf(ang) * r}, fc, {0.0f, 0.0f}};
    }
    for (int i = 0; i < segs; i++) {
        idx[i * 3 + 0] = 0;
        idx[i * 3 + 1] = 1 + i;
        idx[i * 3 + 2] = 2 + i;
    }
    SDL_RenderGeometry(ren, NULL, verts, segs + 2, idx, segs * 3);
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
    for (int corner = 0; corner < 4; corner++) {
        sdl_fill_fan(w->sdl_ren, cx[corner], cy[corner], pr, a0[corner], 1.57079633f, 8, fc);
    }
}
#endif
