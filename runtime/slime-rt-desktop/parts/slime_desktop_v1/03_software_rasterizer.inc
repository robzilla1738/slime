/* ---------- Pure C11 software rasterizer (Headless/Replay & fallback) ---------- */

static int ensure_fb(win_slot_t *w) {
    size_t need = (size_t)w->pixel_w * (size_t)w->pixel_h * 4u;
    if (need == 0) return 0;
    if (need > w->fb_cap) {
        uint8_t *nb = (uint8_t *)realloc(w->fb, need);
        if (!nb) return -1;
        w->fb = nb;
        w->fb_cap = need;
        memset(w->fb, 0, need);
    }
    return 0;
}

static clip_rect_t cur_clip(const win_slot_t *w) {
    clip_rect_t full = {0, 0, (int32_t)w->pixel_w, (int32_t)w->pixel_h};
    if (w->clip_depth == 0) return full;
    return w->clips[w->clip_depth - 1u];
}

static void sw_blend_px(win_slot_t *w, int32_t x, int32_t y, slime_rgba_t c, clip_rect_t cl) {
    if (x < cl.x || y < cl.y || x >= cl.x + cl.w || y >= cl.y + cl.h) return;
    if (x < 0 || y < 0 || (uint32_t)x >= w->pixel_w || (uint32_t)y >= w->pixel_h) return;
    uint8_t *p = w->fb + ((size_t)y * (size_t)w->pixel_w + (size_t)x) * 4u;
    if (c.a == 255u) {
        p[0] = c.r; p[1] = c.g; p[2] = c.b; p[3] = 255u;
    } else if (c.a > 0u) {
        uint32_t a = c.a, ia = 255u - a;
        p[0] = (uint8_t)((c.r * a + p[0] * ia + 127u) / 255u);
        p[1] = (uint8_t)((c.g * a + p[1] * ia + 127u) / 255u);
        p[2] = (uint8_t)((c.b * a + p[2] * ia + 127u) / 255u);
        p[3] = (uint8_t)(a + (p[3] * ia + 127u) / 255u);
    }
}

static void sw_fill_rect(win_slot_t *w, float x, float y, float rw, float rh, float rad, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    float px = x * s, py = y * s, pw = rw * s, ph = rh * s, pr = rad * s;
    if (pr < 0.0f) pr = 0.0f;
    if (pr > pw * 0.5f) pr = pw * 0.5f;
    if (pr > ph * 0.5f) pr = ph * 0.5f;
    clip_rect_t cl = cur_clip(w);
    int32_t x0 = (int32_t)floorf(px), y0 = (int32_t)floorf(py);
    int32_t x1 = (int32_t)ceilf(px + pw), y1 = (int32_t)ceilf(py + ph);
    if (x0 < cl.x) x0 = cl.x;
    if (y0 < cl.y) y0 = cl.y;
    if (x1 > cl.x + cl.w) x1 = cl.x + cl.w;
    if (y1 > cl.y + cl.h) y1 = cl.y + cl.h;
    for (int32_t yy = y0; yy < y1; yy++) {
        for (int32_t xx = x0; xx < x1; xx++) {
            if (pr > 0.0f) {
                float cx = (float)xx + 0.5f, cy = (float)yy + 0.5f;
                float qx = fabsf(cx - (px + pw * 0.5f)) - (pw * 0.5f - pr);
                float qy = fabsf(cy - (py + ph * 0.5f)) - (ph * 0.5f - pr);
                float ox = qx > 0.0f ? qx : 0.0f;
                float oy = qy > 0.0f ? qy : 0.0f;
                if (ox * ox + oy * oy > pr * pr) continue;
            }
            sw_blend_px(w, xx, yy, c, cl);
        }
    }
}

static void sw_fill_circle(win_slot_t *w, float cx, float cy, float r, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    float pcx = cx * s, pcy = cy * s, pr = r * s;
    clip_rect_t cl = cur_clip(w);
    int32_t x0 = (int32_t)floorf(pcx - pr), x1 = (int32_t)ceilf(pcx + pr);
    int32_t y0 = (int32_t)floorf(pcy - pr), y1 = (int32_t)ceilf(pcy + pr);
    float r2 = pr * pr;
    for (int32_t y = y0; y <= y1; y++) {
        for (int32_t x = x0; x <= x1; x++) {
            float dx = (float)x + 0.5f - pcx, dy = (float)y + 0.5f - pcy;
            if (dx * dx + dy * dy <= r2) sw_blend_px(w, x, y, c, cl);
        }
    }
}

static void sw_fill_tri(win_slot_t *w, float x0, float y0, float x1, float y1, float x2, float y2, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    x0 *= s; y0 *= s; x1 *= s; y1 *= s; x2 *= s; y2 *= s;
    float minx = x0 < x1 ? x0 : x1; if (x2 < minx) minx = x2;
    float maxx = x0 > x1 ? x0 : x1; if (x2 > maxx) maxx = x2;
    float miny = y0 < y1 ? y0 : y1; if (y2 < miny) miny = y2;
    float maxy = y0 > y1 ? y0 : y1; if (y2 > maxy) maxy = y2;
    float area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    if (fabsf(area) < 1e-5f) return;
    clip_rect_t cl = cur_clip(w);
    for (int32_t y = (int32_t)floorf(miny); y <= (int32_t)ceilf(maxy); y++) {
        for (int32_t x = (int32_t)floorf(minx); x <= (int32_t)ceilf(maxx); x++) {
            float px = (float)x + 0.5f, py = (float)y + 0.5f;
            float e0 = (x1 - x0) * (py - y0) - (y1 - y0) * (px - x0);
            float e1 = (x2 - x1) * (py - y1) - (y2 - y1) * (px - x1);
            float e2 = (x0 - x2) * (py - y2) - (y0 - y2) * (px - x2);
            if ((area > 0 && e0 >= 0 && e1 >= 0 && e2 >= 0) ||
                (area < 0 && e0 <= 0 && e1 <= 0 && e2 <= 0)) {
                sw_blend_px(w, x, y, c, cl);
            }
        }
    }
}

