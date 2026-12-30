
/* ---------- Stage B: Drawing, Images, Clips, Shaped Text & Capture ---------- */

slime_io_err_t slime_desktop_clear(slime_desktop_v1_t *ctx, uint64_t win, slime_rgba_t c) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_SetRenderDrawColor(w->sdl_ren, c.r, c.g, c.b, c.a);
        SDL_RenderClear(w->sdl_ren);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    size_t count = (size_t)w->pixel_w * (size_t)w->pixel_h;
    for (size_t i = 0; i < count; i++) {
        w->fb[i * 4 + 0] = c.r;
        w->fb[i * 4 + 1] = c.g;
        w->fb[i * 4 + 2] = c.b;
        w->fb[i * 4 + 3] = c.a;
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_fill_rect(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh, float rad, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) { sdl_fill_rect(w, x, y, rw, rh, rad, c); return SLIME_IO_OK; }
#endif
    sw_fill_rect(w, x, y, rw, rh, rad, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_stroke_rect(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh, float t, float rad, slime_rgba_t c
) {
    (void)rad;
    if (t <= 0.0f) return SLIME_IO_OK;
    slime_io_err_t e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y, rw, t, 0.0f, c)) != SLIME_IO_OK) return e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y + rh - t, rw, t, 0.0f, c)) != SLIME_IO_OK) return e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y + t, t, rh - 2.0f * t, 0.0f, c)) != SLIME_IO_OK) return e;
    return slime_desktop_fill_rect(ctx, win, x + rw - t, y + t, t, rh - 2.0f * t, 0.0f, c);
}

slime_io_err_t slime_desktop_draw_line(
    slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float thick, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    float dx = x1 - x0, dy = y1 - y0;
    float len = sqrtf(dx * dx + dy * dy);
    if (len < 1e-4f || thick <= 0.0f) return SLIME_IO_OK;
    float nx = (-dy / len) * (thick * 0.5f);
    float ny = (dx / len) * (thick * 0.5f);
    slime_io_err_t e = slime_desktop_fill_triangle(ctx, win, x0 + nx, y0 + ny, x1 + nx, y1 + ny, x1 - nx, y1 - ny, c);
    if (e != SLIME_IO_OK) return e;
    return slime_desktop_fill_triangle(ctx, win, x0 + nx, y0 + ny, x1 - nx, y1 - ny, x0 - nx, y0 - ny, c);
}

slime_io_err_t slime_desktop_fill_triangle(
    slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float x2, float y2, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        float s = w->scale;
        SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
        SDL_Vertex v[3] = {
            {{x0 * s, y0 * s}, fc, {0.0f, 0.0f}},
            {{x1 * s, y1 * s}, fc, {0.0f, 0.0f}},
            {{x2 * s, y2 * s}, fc, {0.0f, 0.0f}},
        };
        SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
        SDL_RenderGeometry(w->sdl_ren, NULL, v, 3, NULL, 0);
        return SLIME_IO_OK;
    }
#endif
    sw_fill_tri(w, x0, y0, x1, y1, x2, y2, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_fill_circle(
    slime_desktop_v1_t *ctx, uint64_t win, float cx, float cy, float r, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        const int segs = 20;
        float s = w->scale;
        SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
        SDL_Vertex verts[22];
        int idx[20 * 3];
        verts[0].position.x = cx * s;
        verts[0].position.y = cy * s;
        verts[0].color = fc;
        verts[0].tex_coord.x = 0.0f;
        verts[0].tex_coord.y = 0.0f;
        for (int i = 0; i <= segs; i++) {
            float a = (6.2831853f * (float)i) / (float)segs;
            verts[1 + i].position.x = (cx + cosf(a) * r) * s;
            verts[1 + i].position.y = (cy + sinf(a) * r) * s;
            verts[1 + i].color = fc;
            verts[1 + i].tex_coord.x = 0.0f;
            verts[1 + i].tex_coord.y = 0.0f;
        }
        for (int i = 0; i < segs; i++) {
            idx[i * 3 + 0] = 0;
            idx[i * 3 + 1] = 1 + i;
            idx[i * 3 + 2] = 2 + i;
        }
        SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
        SDL_RenderGeometry(w->sdl_ren, NULL, verts, segs + 2, idx, segs * 3);
        return SLIME_IO_OK;
    }
#endif
    sw_fill_circle(w, cx, cy, r, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_image_create(
    slime_desktop_v1_t *ctx, uint64_t win, const uint8_t *rgba, uint32_t iw, uint32_t ih, uint64_t *out_img
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !rgba || iw == 0 || ih == 0 || iw > 16384u || ih > 16384u || !out_img) {
        return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    }
    if ((size_t)ih > (SIZE_MAX / 4u) / (size_t)iw) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    uint32_t slot = MAX_IMAGES;
    for (uint32_t i = 0; i < MAX_IMAGES; i++) {
        if (!w->images[i].alive) { slot = i; break; }
    }
    if (slot == MAX_IMAGES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    img_slot_t *im = &w->images[slot];
    uint32_t next_gen = im->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(im, 0, sizeof(*im));
    im->gen = next_gen;
    im->w = iw;
    im->h = ih;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        im->tex = SDL_CreateTexture(w->sdl_ren, SDL_PIXELFORMAT_RGBA32, SDL_TEXTUREACCESS_STATIC, (int)iw, (int)ih);
        if (!im->tex) return SLIME_IO_ERR_IO;
        SDL_UpdateTexture(im->tex, NULL, rgba, (int)(iw * 4u));
        SDL_SetTextureBlendMode(im->tex, SDL_BLENDMODE_BLEND);
        im->alive = 1;
        *out_img = make_handle(slot, im->gen);
        return SLIME_IO_OK;
    }
#endif
    size_t bytes = (size_t)iw * (size_t)ih * 4u;
    im->rgba = (uint8_t *)malloc(bytes);
    if (!im->rgba) return SLIME_IO_ERR_NO_SPACE;
    memcpy(im->rgba, rgba, bytes);
    im->alive = 1;
    *out_img = make_handle(slot, im->gen);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_image_destroy(slime_desktop_v1_t *ctx, uint64_t win, uint64_t image) {
    win_slot_t *w = get_win(ctx, win);
    img_slot_t *im = get_img(w, image);
    if (!im) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (im->tex) { SDL_DestroyTexture(im->tex); im->tex = NULL; }
#endif
    free(im->rgba);
    im->rgba = NULL;
    im->alive = 0;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_draw_image(
    slime_desktop_v1_t *ctx, uint64_t win, uint64_t image, float dx, float dy, float dw, float dh
) {
    win_slot_t *w = get_win(ctx, win);
    img_slot_t *im = get_img(w, image);
    if (!im) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren && im->tex) {
        float s = w->scale;
        SDL_FRect dst = {dx * s, dy * s, dw * s, dh * s};
        SDL_RenderTexture(w->sdl_ren, im->tex, NULL, &dst);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    float s = w->scale;
    int32_t x0 = (int32_t)floorf(dx * s), y0 = (int32_t)floorf(dy * s);
    int32_t pw = (int32_t)ceilf(dw * s), ph = (int32_t)ceilf(dh * s);
    clip_rect_t cl = cur_clip(w);
    for (int32_t yy = 0; yy < ph; yy++) {
        uint32_t sy = (uint32_t)((size_t)yy * im->h / (size_t)(ph > 0 ? ph : 1));
        for (int32_t xx = 0; xx < pw; xx++) {
            uint32_t sx = (uint32_t)((size_t)xx * im->w / (size_t)(pw > 0 ? pw : 1));
            const uint8_t *sp = im->rgba + ((size_t)sy * im->w + sx) * 4u;
            slime_rgba_t c = {sp[0], sp[1], sp[2], sp[3]};
            sw_blend_px(w, x0 + xx, y0 + yy, c, cl);
        }
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_push_clip(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (w->clip_depth >= MAX_CLIPS) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    float s = w->scale;
    clip_rect_t next = {
        (int32_t)floorf(x * s),
        (int32_t)floorf(y * s),
        (int32_t)ceilf(rw * s),
        (int32_t)ceilf(rh * s)
    };
    clip_rect_t prev = cur_clip(w);
    int32_t x0 = next.x > prev.x ? next.x : prev.x;
    int32_t y0 = next.y > prev.y ? next.y : prev.y;
    int32_t x1 = (next.x + next.w) < (prev.x + prev.w) ? (next.x + next.w) : (prev.x + prev.w);
    int32_t y1 = (next.y + next.h) < (prev.y + prev.h) ? (next.y + next.h) : (prev.y + prev.h);
    w->clips[w->clip_depth].x = x0;
    w->clips[w->clip_depth].y = y0;
    w->clips[w->clip_depth].w = x1 > x0 ? x1 - x0 : 0;
    w->clips[w->clip_depth].h = y1 > y0 ? y1 - y0 : 0;
    w->clip_depth++;
#if defined(SLIME_HAS_SDL3)
    sdl_apply_clip(w);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_pop_clip(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (w->clip_depth > 0) w->clip_depth--;
#if defined(SLIME_HAS_SDL3)
    sdl_apply_clip(w);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_load_font_memory(
    slime_desktop_v1_t *ctx, const uint8_t *ttf_bytes, size_t len
) {
    if (!ctx || !ttf_bytes || len == 0) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t *copy = (uint8_t *)malloc(len);
    if (!copy) return SLIME_IO_ERR_NO_SPACE;
    memcpy(copy, ttf_bytes, len);
    free(ctx->font_mem);
    ctx->font_mem = copy;
    ctx->font_mem_len = len;
#if defined(SLIME_HAS_SDL3_TTF)
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].primary) TTF_CloseFont(ctx->fonts[i].primary);
        if (ctx->fonts[i].fb_arabic) TTF_CloseFont(ctx->fonts[i].fb_arabic);
        if (ctx->fonts[i].fb_cjk) TTF_CloseFont(ctx->fonts[i].fb_cjk);
        if (ctx->fonts[i].fb_emoji) TTF_CloseFont(ctx->fonts[i].fb_emoji);
    }
    ctx->font_count = 0;
#endif
    return SLIME_IO_OK;
}

#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
static uint32_t utf8_decode(const char *s, size_t n, size_t *step) {
    uint8_t b0 = (uint8_t)s[0];
    if (b0 < 0x80u) { *step = 1; return b0; }
    if ((b0 & 0xE0u) == 0xC0u && n >= 2) {
        *step = 2;
        return ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)((uint8_t)s[1] & 0x3Fu);
    }
    if ((b0 & 0xF0u) == 0xE0u && n >= 3) {
        *step = 3;
        return ((uint32_t)(b0 & 0x0Fu) << 12) | ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 6) |
               (uint32_t)((uint8_t)s[2] & 0x3Fu);
    }
    if ((b0 & 0xF8u) == 0xF0u && n >= 4) {
        *step = 4;
        return ((uint32_t)(b0 & 0x07u) << 18) | ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 12) |
               ((uint32_t)((uint8_t)s[2] & 0x3Fu) << 6) | (uint32_t)((uint8_t)s[3] & 0x3Fu);
    }
    *step = 1;
    return 0xFFFDu;
}

static int is_emoji_cp(uint32_t cp) {
    return (cp >= 0x1F000u && cp <= 0x1FAFFu) || (cp >= 0x2600u && cp <= 0x27BFu);
}

static float draw_text_run(
    win_slot_t *w, TTF_Font *font, const char *run, size_t rlen,
    float px_x, float px_y, float target_h, int scale_down, SDL_Color sc
) {
    SDL_Surface *surf = TTF_RenderText_Blended(font, run, rlen, sc);
    if (!surf) return 0.0f;
    float dw = (float)surf->w;
    float dh = (float)surf->h;
    float dy = 0.0f;
    if (scale_down && dh > target_h * 1.15f) {
        float k = target_h / dh;
        dw *= k;
        dh = target_h;
        dy = (target_h - dh) * 0.5f;
    }
    SDL_Texture *tex = SDL_CreateTextureFromSurface(w->sdl_ren, surf);
    if (tex) {
        SDL_SetTextureScaleMode(tex, scale_down ? SDL_SCALEMODE_LINEAR : SDL_SCALEMODE_NEAREST);
        SDL_SetTextureBlendMode(tex, SDL_BLENDMODE_BLEND);
        SDL_FRect dst = {px_x, px_y + dy, dw, dh};
        SDL_RenderTexture(w->sdl_ren, tex, NULL, &dst);
        SDL_DestroyTexture(tex);
    }
    SDL_DestroySurface(surf);
    return dw;
}
#endif

slime_io_err_t slime_desktop_draw_text(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t len,
    float x, float y, float font_px, slime_rgba_t c, uint32_t flags
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (!text || len == 0) return SLIME_IO_OK;
#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        if (has_rtl_codepoint(text, len)) flags |= SLIME_DESKTOP_TEXT_RTL;
        font_entry_t *fe = get_font(ctx, font_px, w->scale, flags);
        if (!fe) return SLIME_IO_ERR_IO;
        SDL_Color sc = {c.r, c.g, c.b, c.a};
        float pen_x = x * w->scale;
        float pen_y = y * w->scale;
        float target_h = (float)TTF_GetFontHeight(fe->primary);
        if (target_h < font_px * w->scale) target_h = font_px * w->scale;
        size_t pos = 0;
        while (pos < len) {
            size_t step = 1;
            int em = is_emoji_cp(utf8_decode(text + pos, len - pos, &step));
            size_t start = pos;
            pos += step;
            while (pos < len) {
                size_t s2 = 1;
                if (is_emoji_cp(utf8_decode(text + pos, len - pos, &s2)) != em) break;
                pos += s2;
            }
            TTF_Font *f = (em && fe->fb_emoji) ? fe->fb_emoji : fe->primary;
            pen_x += draw_text_run(w, f, text + start, pos - start, pen_x, pen_y, target_h, em, sc);
        }
        return SLIME_IO_OK;
    }
#else
    (void)x; (void)y; (void)font_px; (void)c; (void)flags;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_measure_text(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t len,
    float font_px, uint32_t flags, float *out_w, float *out_h
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_w || !out_h) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (!text || len == 0) { *out_w = 0.0f; *out_h = font_px; return SLIME_IO_OK; }
#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
    if (has_rtl_codepoint(text, len)) flags |= SLIME_DESKTOP_TEXT_RTL;
    font_entry_t *fe = get_font(ctx, font_px, w->scale, flags);
    if (fe) {
        float target_h = (float)TTF_GetFontHeight(fe->primary);
        if (target_h < font_px * w->scale) target_h = font_px * w->scale;
        float total_w = 0.0f;
        float max_h = 0.0f;
        size_t pos = 0;
        while (pos < len) {
            size_t step = 1;
            int em = is_emoji_cp(utf8_decode(text + pos, len - pos, &step));
            size_t start = pos;
            pos += step;
            while (pos < len) {
                size_t s2 = 1;
                if (is_emoji_cp(utf8_decode(text + pos, len - pos, &s2)) != em) break;
                pos += s2;
            }
            TTF_Font *f = (em && fe->fb_emoji) ? fe->fb_emoji : fe->primary;
            int mw = 0, mh = 0;
            if (TTF_GetStringSize(f, text + start, pos - start, &mw, &mh)) {
                float rw = (float)mw, rh = (float)mh;
                if (em && rh > target_h * 1.15f) {
                    rw *= target_h / rh;
                    rh = target_h;
                }
                total_w += rw;
                if (rh > max_h) max_h = rh;
            }
        }
        *out_w = total_w / w->scale;
        *out_h = (max_h > 0.0f ? max_h : target_h) / w->scale;
        return SLIME_IO_OK;
    }
#else
    (void)flags;
#endif
    size_t scalars = 0;
    for (size_t i = 0; i < len; i++) {
        if (((uint8_t)text[i] & 0xC0u) != 0x80u) scalars++;
    }
    *out_w = (float)scalars * font_px * 0.55f;
    *out_h = font_px * 1.25f;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_capture_rgba(
    slime_desktop_v1_t *ctx, uint64_t win,
    uint32_t *out_pw, uint32_t *out_ph,
    uint8_t *dst, size_t dst_cap, size_t *out_needed
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_pw || !out_ph || !out_needed) {
        return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    }
    *out_pw = w->pixel_w;
    *out_ph = w->pixel_h;
    size_t need = (size_t)w->pixel_w * (size_t)w->pixel_h * 4u;
    *out_needed = need;
    if (!dst || dst_cap < need) return SLIME_IO_ERR_LIMIT_EXCEEDED;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_Surface *surf = SDL_RenderReadPixels(w->sdl_ren, NULL);
        if (!surf) return SLIME_IO_ERR_IO;
        SDL_Surface *rgba = surf->format == SDL_PIXELFORMAT_RGBA32
            ? surf : SDL_ConvertSurface(surf, SDL_PIXELFORMAT_RGBA32);
        if (!rgba) { SDL_DestroySurface(surf); return SLIME_IO_ERR_IO; }
        *out_pw = (uint32_t)rgba->w;
        *out_ph = (uint32_t)rgba->h;
        need = (size_t)rgba->w * (size_t)rgba->h * 4u;
        *out_needed = need;
        if (dst_cap < need) {
            if (rgba != surf) SDL_DestroySurface(rgba);
            SDL_DestroySurface(surf);
            return SLIME_IO_ERR_LIMIT_EXCEEDED;
        }
        for (int y = 0; y < rgba->h; y++) {
            memcpy(dst + (size_t)y * (size_t)rgba->w * 4u,
                   (const uint8_t *)rgba->pixels + (size_t)y * (size_t)rgba->pitch,
                   (size_t)rgba->w * 4u);
        }
        if (rgba != surf) SDL_DestroySurface(rgba);
        SDL_DestroySurface(surf);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    memcpy(dst, w->fb, need);
    return SLIME_IO_OK;
}
