
int slime_fb_init(SlimeFrameBuffer *fb, uint32_t width, uint32_t height) {
    if (!fb || width == 0 || height == 0) {
        return -1;
    }
    size_t w = (size_t)width;
    size_t h = (size_t)height;
    if (w > (size_t)-1 / h || (w * h) > (size_t)-1 / 4u) {
        return -1;
    }
    size_t bytes = w * h * 4u;
    uint8_t *px = (uint8_t *)slime_alloc(bytes, 16);
    if (!px) {
        return -1;
    }
    memset(px, 0, bytes);
    fb->pixels = px;
    fb->width = width;
    fb->height = height;
    fb->owns_buffer = 1;
    return 0;
}

void slime_fb_free(SlimeFrameBuffer *fb) {
    if (!fb) {
        return;
    }
    if (fb->owns_buffer && fb->pixels) {
        size_t bytes = (size_t)fb->width * (size_t)fb->height * 4u;
        slime_free(fb->pixels, bytes);
    }
    memset(fb, 0, sizeof(*fb));
}

void slime_fb_clear(SlimeFrameBuffer *fb, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    if (!fb || !fb->pixels) {
        return;
    }
    size_t total = (size_t)fb->width * (size_t)fb->height;
    for (size_t i = 0; i < total; i++) {
        uint8_t *p = fb->pixels + i * 4u;
        p[0] = r;
        p[1] = g;
        p[2] = b;
        p[3] = a;
    }
}

void slime_fb_blend_pixel(SlimeFrameBuffer *fb, int32_t x, int32_t y, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    if (!fb || !fb->pixels || x < 0 || y < 0) {
        return;
    }
    if ((uint32_t)x >= fb->width || (uint32_t)y >= fb->height || a == 0) {
        return;
    }
    uint8_t *dst = fb->pixels + (((size_t)y * (size_t)fb->width + (size_t)x) * 4u);
    if (a == 255) {
        dst[0] = r;
        dst[1] = g;
        dst[2] = b;
        dst[3] = 255;
        return;
    }
    uint32_t sa = (uint32_t)a;
    uint32_t inv = 255u - sa;
    dst[0] = (uint8_t)((sa * (uint32_t)r + inv * (uint32_t)dst[0] + 127u) / 255u);
    dst[1] = (uint8_t)((sa * (uint32_t)g + inv * (uint32_t)dst[1] + 127u) / 255u);
    dst[2] = (uint8_t)((sa * (uint32_t)b + inv * (uint32_t)dst[2] + 127u) / 255u);
    dst[3] = (uint8_t)(sa + ((uint32_t)dst[3] * inv + 127u) / 255u);
}

void slime_fb_fill_rect(SlimeFrameBuffer *fb, int32_t x, int32_t y, int32_t w, int32_t h, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    if (!fb || !fb->pixels || w <= 0 || h <= 0) {
        return;
    }
    int64_t x0 = x < 0 ? 0 : x;
    int64_t y0 = y < 0 ? 0 : y;
    int64_t x1 = (int64_t)x + w;
    int64_t y1 = (int64_t)y + h;
    if (x1 > (int64_t)fb->width) {
        x1 = (int64_t)fb->width;
    }
    if (y1 > (int64_t)fb->height) {
        y1 = (int64_t)fb->height;
    }
    for (int64_t py = y0; py < y1; py++) {
        for (int64_t px = x0; px < x1; px++) {
            slime_fb_blend_pixel(fb, (int32_t)px, (int32_t)py, r, g, b, a);
        }
    }
}

/* Compact built-in 5x7 ASCII font (uppercase-folded, 5 vertical columns, LSB = top row). */
static void glyph_5x7(char c, uint8_t cols[5]) {
    static const char keys[] = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ:=-./_ ";
    static const uint8_t bits[43][5] = {
        {0x3E,0x51,0x49,0x45,0x3E}, {0x00,0x42,0x7F,0x40,0x00}, {0x42,0x61,0x51,0x49,0x46}, {0x21,0x41,0x45,0x4B,0x31},
        {0x18,0x14,0x12,0x7F,0x10}, {0x27,0x45,0x45,0x45,0x39}, {0x3C,0x4A,0x49,0x49,0x30}, {0x01,0x71,0x09,0x05,0x03},
        {0x36,0x49,0x49,0x49,0x36}, {0x06,0x49,0x49,0x29,0x1E}, {0x7E,0x11,0x11,0x11,0x7E}, {0x7F,0x49,0x49,0x49,0x36},
        {0x3E,0x41,0x41,0x41,0x22}, {0x7F,0x41,0x41,0x22,0x1C}, {0x7F,0x49,0x49,0x49,0x41}, {0x7F,0x09,0x09,0x09,0x01},
        {0x3E,0x41,0x49,0x49,0x7A}, {0x7F,0x08,0x08,0x08,0x7F}, {0x00,0x41,0x7F,0x41,0x00}, {0x20,0x40,0x41,0x3F,0x01},
        {0x7F,0x08,0x14,0x22,0x41}, {0x7F,0x40,0x40,0x40,0x40}, {0x7F,0x02,0x0C,0x02,0x7F}, {0x7F,0x04,0x08,0x10,0x7F},
        {0x3E,0x41,0x41,0x41,0x3E}, {0x7F,0x09,0x09,0x09,0x06}, {0x3E,0x41,0x51,0x21,0x5E}, {0x7F,0x09,0x19,0x29,0x46},
        {0x46,0x49,0x49,0x49,0x31}, {0x01,0x01,0x7F,0x01,0x01}, {0x3F,0x40,0x40,0x40,0x3F}, {0x1F,0x20,0x40,0x20,0x1F},
        {0x3F,0x40,0x38,0x40,0x3F}, {0x63,0x14,0x08,0x14,0x63}, {0x07,0x08,0x70,0x08,0x07}, {0x61,0x51,0x49,0x45,0x43},
        {0x00,0x36,0x36,0x00,0x00}, {0x14,0x14,0x14,0x14,0x14}, {0x08,0x08,0x08,0x08,0x08}, {0x00,0x60,0x60,0x00,0x00},
        {0x20,0x10,0x08,0x04,0x02}, {0x40,0x40,0x40,0x40,0x40}, {0x00,0x00,0x00,0x00,0x00},
    };
    static const uint8_t box[5] = {0x7F, 0x41, 0x41, 0x41, 0x7F};
    if (c >= 'a' && c <= 'z') c = (char)(c - 'a' + 'A');
    const char *hit = c != '\0' ? strchr(keys, c) : NULL;
    memcpy(cols, hit ? bits[(size_t)(hit - keys)] : box, 5);
}

static double edge_fn(double ax, double ay, double bx, double by, double px, double py) {
    return (px - ax) * (by - ay) - (py - ay) * (bx - ax);
}

void slime_fb_fill_triangle(
    SlimeFrameBuffer *fb,
    float x0, float y0,
    float x1, float y1,
    float x2, float y2,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
) {
    if (!fb || !fb->pixels || a == 0 || fb->width > 0x7FFFFFFFu || fb->height > 0x7FFFFFFFu) {
        return;
    }
    if (!is_finite_f(x0) || !is_finite_f(y0) || !is_finite_f(x1) || !is_finite_f(y1) || !is_finite_f(x2) || !is_finite_f(y2)) {
        return;
    }
    double dx0 = (double)x0, dy0 = (double)y0;
    double dx1 = (double)x1, dy1 = (double)y1;
    double dx2 = (double)x2, dy2 = (double)y2;
    double area = edge_fn(dx0, dy0, dx1, dy1, dx2, dy2);
    if (area == 0.0 || (area - area) != 0.0) {
        return;
    }
    if (area < 0.0) {
        double tx = dx1, ty = dy1;
        dx1 = dx2; dy1 = dy2;
        dx2 = tx; dy2 = ty;
    }
    double min_x = dx0 < dx1 ? dx0 : dx1, max_x = dx0 > dx1 ? dx0 : dx1;
    double min_y = dy0 < dy1 ? dy0 : dy1, max_y = dy0 > dy1 ? dy0 : dy1;
    if (dx2 < min_x) min_x = dx2;
    if (dx2 > max_x) max_x = dx2;
    if (dy2 < min_y) min_y = dy2;
    if (dy2 > max_y) max_y = dy2;

    double fw = (double)fb->width, fh = (double)fb->height;
    if (max_x < 0.0 || max_y < 0.0 || min_x >= fw || min_y >= fh) {
        return;
    }
    if (min_x < 0.0) min_x = 0.0;
    if (min_y < 0.0) min_y = 0.0;
    if (max_x > fw - 1.0) max_x = fw - 1.0;
    if (max_y > fh - 1.0) max_y = fh - 1.0;

    int32_t ix0 = (int32_t)min_x, ix1 = (int32_t)max_x;
    int32_t iy0 = (int32_t)min_y, iy1 = (int32_t)max_y;
    for (int32_t py = iy0; py <= iy1; py++) {
        double cy = (double)py + 0.5;
        for (int32_t px = ix0; px <= ix1; px++) {
            double cx = (double)px + 0.5;
            double w0 = edge_fn(dx1, dy1, dx2, dy2, cx, cy);
            double w1 = edge_fn(dx2, dy2, dx0, dy0, cx, cy);
            double w2 = edge_fn(dx0, dy0, dx1, dy1, cx, cy);
            if (w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0) {
                slime_fb_blend_pixel(fb, px, py, r, g, b, a);
            }
        }
    }
}

void slime_fb_draw_text(
    SlimeFrameBuffer *fb,
    int32_t x, int32_t y,
    const char *text,
    uint32_t scale,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
) {
    if (!fb || !fb->pixels || !text || scale == 0 || a == 0) {
        return;
    }
    int64_t s = (int64_t)(scale > 16u ? 16u : scale);
    int64_t fw = (int64_t)fb->width;
    int64_t fh = (int64_t)fb->height;
    int64_t cx = (int64_t)x;
    int64_t cy = (int64_t)y;
    for (size_t i = 0; text[i] != '\0'; i++) {
        if (text[i] == '\n') {
            cx = (int64_t)x;
            if (cy < fh) {
                cy += 9 * s;
            }
            continue;
        }
        if (cy + 7 * s > 0 && cy < fh && cx + 5 * s > 0 && cx < fw) {
            uint8_t cols[5];
            glyph_5x7(text[i], cols);
            for (int64_t col = 0; col < 5; col++) {
                for (int64_t row = 0; row < 7; row++) {
                    if ((cols[col] & (1u << row)) != 0) {
                        int64_t gx = cx + col * s;
                        int64_t gy = cy + row * s;
                        if (gx < fw && gy < fh && gx + s > 0 && gy + s > 0) {
                            slime_fb_fill_rect(fb, (int32_t)gx, (int32_t)gy, (int32_t)s, (int32_t)s, r, g, b, a);
                        }
                    }
                }
            }
        }
        if (cx < fw) {
            cx += 6 * s;
        }
    }
}

void slime_fb_draw_circle(SlimeFrameBuffer *fb, float cx, float cy, float radius, uint8_t r, uint8_t g, uint8_t b, uint8_t a) {
    if (!fb || !fb->pixels || a == 0 || !is_finite_f(cx) || !is_finite_f(cy) || !is_finite_f(radius) || !(radius > 0.0f)) {
        return;
    }
    if (fb->width > 0x7FFFFFFFu || fb->height > 0x7FFFFFFFu) {
        return;
    }
    double min_x = (double)cx - (double)radius;
    double min_y = (double)cy - (double)radius;
    double max_x = (double)cx + (double)radius + 1.0;
    double max_y = (double)cy + (double)radius + 1.0;
    double fw = (double)fb->width;
    double fh = (double)fb->height;
    if (max_x <= 0.0 || max_y <= 0.0 || min_x >= fw || min_y >= fh) {
        return;
    }
    if (min_x < 0.0) min_x = 0.0;
    if (min_y < 0.0) min_y = 0.0;
    if (max_x > fw) max_x = fw;
    if (max_y > fh) max_y = fh;
    int32_t x0 = (int32_t)min_x;
    int32_t y0 = (int32_t)min_y;
    int32_t x1 = (int32_t)max_x;
    int32_t y1 = (int32_t)max_y;
    float r_sq = radius * radius;
    for (int32_t py = y0; py < y1; py++) {
        float dy = ((float)py + 0.5f) - cy;
        for (int32_t px = x0; px < x1; px++) {
            float dx = ((float)px + 0.5f) - cx;
            float d_sq = dx * dx + dy * dy;
            if (d_sq <= r_sq) {
                float falloff = clamp01f(1.0f - (d_sq / r_sq));
                uint8_t ea = (uint8_t)(((uint32_t)a * (uint32_t)to_u8_clamped(falloff) + 127u) / 255u);
                slime_fb_blend_pixel(fb, px, py, r, g, b, ea);
            }
        }
    }
}

void slime_fb_draw_soa_particles(
    SlimeFrameBuffer *fb,
    const float *pos_xy,
    const float *life,
    const float *color_rgba,
    size_t count,
    float radius
) {
    if (!fb || !fb->pixels || !pos_xy || !color_rgba || count == 0) {
        return;
    }
    float hw = (float)fb->width * 0.5f;
    float hh = (float)fb->height * 0.5f;
    for (size_t i = 0; i < count; i++) {
        float opacity = life ? clamp01f(life[i]) : 1.0f;
        if (opacity <= 0.0f) {
            continue;
        }
        float sx = hw + pos_xy[i * 2u];
        float sy = hh - pos_xy[i * 2u + 1u];
        uint8_t r = to_u8_clamped(color_rgba[i * 4u]);
        uint8_t g = to_u8_clamped(color_rgba[i * 4u + 1u]);
        uint8_t b = to_u8_clamped(color_rgba[i * 4u + 2u]);
        uint8_t a = to_u8_clamped(color_rgba[i * 4u + 3u] * opacity);
        slime_fb_draw_circle(fb, sx, sy, radius, r, g, b, a);
    }
}

uint64_t slime_fb_hash_fnv1a(const SlimeFrameBuffer *fb) {
    uint64_t h = fnv1a_init();
    if (!fb || !fb->pixels) {
        return h;
    }
    h = fnv1a_update(h, &fb->width, sizeof(fb->width));
    h = fnv1a_update(h, &fb->height, sizeof(fb->height));
    h = fnv1a_update(h, fb->pixels, (size_t)fb->width * (size_t)fb->height * 4u);
    return h;
}

int slime_fb_write_ppm(const SlimeFrameBuffer *fb, const char *path) {
    if (!fb || !fb->pixels || !path) {
        return -1;
    }
    FILE *fp = fopen(path, "wb");
    if (!fp) {
        return -1;
    }
    int ok = (fprintf(fp, "P6\n%u %u\n255\n", fb->width, fb->height) > 0);
    size_t total = (size_t)fb->width * (size_t)fb->height;
    for (size_t i = 0; ok && i < total; i++) {
        const uint8_t *p = fb->pixels + i * 4u;
        if (fwrite(p, 1, 3, fp) != 3) {
            ok = 0;
        }
    }
    if (fclose(fp) != 0) {
        ok = 0;
    }
    return ok ? 0 : -1;
}

/* --- Zero-dependency valid PNG writer (stored DEFLATE + CRC-32 + Adler-32) --- */
