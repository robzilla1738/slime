/*
 * Deterministic headless native host implementation for Slime.
 * Compiles cleanly with `-std=c11 -Wall -Wextra -Werror -pedantic` and zero `-lm`.
 */

#include "slime_native_host.h"

#include <stdio.h>
#include <string.h>

static uint64_t fnv1a_update(uint64_t hash, const void *data, size_t len) {
    const uint8_t *bytes = (const uint8_t *)data;
    for (size_t i = 0; i < len; i++) {
        hash ^= (uint64_t)bytes[i];
        hash *= 1099511628211ULL;
    }
    return hash;
}

static uint64_t fnv1a_init(void) {
    return 14695981039346656037ULL;
}

static float clamp01f(float v) {
    if (!(v > 0.0f)) {
        return 0.0f;
    }
    if (v > 1.0f) {
        return 1.0f;
    }
    return v;
}

static uint8_t to_u8_clamped(float v) {
    float c = clamp01f(v) * 255.0f + 0.5f;
    if (c >= 255.0f) {
        return 255;
    }
    return (uint8_t)c;
}

static int is_finite_d(double x) {
    return (x - x) == 0.0;
}

static int is_finite_f(float x) {
    return (x - x) == 0.0f;
}

static double slime_sqrt_d(double x) {
    if (!(x > 0.0)) {
        return 0.0;
    }
    if (!is_finite_d(x)) {
        return x;
    }
    double g = x > 1.0 ? x : 1.0;
    for (int i = 0; i < 64; i++) {
        double next = 0.5 * (g + x / g);
        if (next == g) {
            break;
        }
        g = next;
    }
    return g;
}

static void write_le16(uint8_t *dst, uint16_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8) & 0xFFu);
}

static void write_le32(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8) & 0xFFu);
    dst[2] = (uint8_t)((v >> 16) & 0xFFu);
    dst[3] = (uint8_t)((v >> 24) & 0xFFu);
}

static void write_be32(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)((v >> 24) & 0xFFu);
    dst[1] = (uint8_t)((v >> 16) & 0xFFu);
    dst[2] = (uint8_t)((v >> 8) & 0xFFu);
    dst[3] = (uint8_t)(v & 0xFFu);
}

/* --- Clock --- */

void slime_clock_init(SlimeClock *clock, double fixed_dt, uint32_t max_substeps) {
    if (!clock) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    clock->fixed_dt = fixed_dt > 0.0 ? fixed_dt : (1.0 / 60.0);
    clock->max_delta = 0.1;
    clock->accumulator = 0.0;
    clock->sim_time = 0.0;
    clock->max_substeps = max_substeps > 0 ? max_substeps : 8;
    clock->tick = 0;
}

uint32_t slime_clock_step(SlimeClock *clock, double delta_sec) {
    if (!clock) {
        return 0;
    }
    double clamped = 0.0;
    if (delta_sec > 0.0) {
        clamped = delta_sec > clock->max_delta ? clock->max_delta : delta_sec;
    }
    clock->accumulator += clamped;
    uint32_t steps = 0;
    while (clock->accumulator >= clock->fixed_dt && steps < clock->max_substeps) {
        clock->accumulator -= clock->fixed_dt;
        clock->sim_time += clock->fixed_dt;
        clock->tick += 1;
        steps += 1;
    }
    if (steps == clock->max_substeps && clock->accumulator >= clock->fixed_dt) {
        clock->accumulator = 0.0;
    }
    return steps;
}

/* --- Input --- */

void slime_input_init(SlimeInput *input) {
    if (!input) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    memset(input, 0, sizeof(*input));
}

void slime_input_set_key(SlimeInput *input, uint32_t key_id, int down) {
    if (!input || key_id >= 64) {
        return;
    }
    uint64_t bit = 1ULL << key_id;
    if (down) {
        if ((input->keys_down & bit) == 0) {
            input->keys_pressed |= bit;
        }
        input->keys_down |= bit;
    } else {
        if ((input->keys_down & bit) != 0) {
            input->keys_released |= bit;
        }
        input->keys_down &= ~bit;
    }
}

void slime_input_set_pointer(SlimeInput *input, float x, float y, int down, uint32_t buttons) {
    if (!input) {
        return;
    }
    input->pointer_dx += x - input->pointer_x;
    input->pointer_dy += y - input->pointer_y;
    input->pointer_x = x;
    input->pointer_y = y;
    input->pointer_down = down ? 1 : 0;
    input->pointer_buttons = buttons;
}

int slime_input_is_down(const SlimeInput *input, uint32_t key_id) {
    return (input && key_id < 64 && (input->keys_down & (1ULL << key_id)) != 0) ? 1 : 0;
}

int slime_input_was_pressed(const SlimeInput *input, uint32_t key_id) {
    return (input && key_id < 64 && (input->keys_pressed & (1ULL << key_id)) != 0) ? 1 : 0;
}

int slime_input_was_released(const SlimeInput *input, uint32_t key_id) {
    return (input && key_id < 64 && (input->keys_released & (1ULL << key_id)) != 0) ? 1 : 0;
}

void slime_input_end_frame(SlimeInput *input) {
    if (!input) {
        return;
    }
    input->keys_pressed = 0;
    input->keys_released = 0;
    input->pointer_dx = 0.0f;
    input->pointer_dy = 0.0f;
}

/* --- Audio --- */

int slime_audio_init(SlimeAudio *audio, uint32_t sample_rate, uint16_t channels, size_t cap_frames) {
    if (!audio || sample_rate == 0 || channels == 0 || cap_frames == 0) {
        return -1;
    }
    if (cap_frames > (size_t)-1 / channels || (cap_frames * channels) > (size_t)-1 / sizeof(float)) {
        return -1;
    }
    size_t bytes = cap_frames * channels * sizeof(float);
    float *buf = (float *)slime_alloc(bytes, sizeof(float));
    if (!buf) {
        return -1;
    }
    memset(buf, 0, bytes);
    audio->samples = buf;
    audio->sample_rate = sample_rate;
    audio->channels = channels;
    audio->cap_frames = cap_frames;
    audio->frame_count = 0;
    audio->owns_buffer = 1;
    return 0;
}

void slime_audio_init_borrowed(SlimeAudio *audio, float *buf, uint32_t sample_rate, uint16_t channels, size_t cap_frames) {
    if (!audio || !buf || sample_rate == 0 || channels == 0) {
        slime_trap(SLIME_TRAP_PANIC);
    }
    if (cap_frames > (size_t)-1 / channels || (cap_frames * channels) > (size_t)-1 / sizeof(float)) {
        slime_trap(SLIME_TRAP_OOM);
    }
    audio->samples = buf;
    audio->sample_rate = sample_rate;
    audio->channels = channels;
    audio->cap_frames = cap_frames;
    audio->frame_count = 0;
    audio->owns_buffer = 0;
}

void slime_audio_free(SlimeAudio *audio) {
    if (!audio) {
        return;
    }
    if (audio->owns_buffer && audio->samples) {
        size_t bytes = audio->cap_frames * audio->channels * sizeof(float);
        slime_free(audio->samples, bytes);
    }
    memset(audio, 0, sizeof(*audio));
}

void slime_audio_clear(SlimeAudio *audio) {
    if (!audio || !audio->samples) {
        return;
    }
    audio->frame_count = 0;
}

int slime_audio_push_frame(SlimeAudio *audio, const float *frame_samples) {
    if (!audio || !audio->samples || !frame_samples || audio->frame_count >= audio->cap_frames) {
        return -1;
    }
    size_t base = audio->frame_count * audio->channels;
    for (uint16_t ch = 0; ch < audio->channels; ch++) {
        float s = frame_samples[ch];
        if (!(s == s)) {
            s = 0.0f; /* NaN -> silence */
        } else if (s > 1.0f) {
            s = 1.0f;
        } else if (s < -1.0f) {
            s = -1.0f;
        }
        audio->samples[base + ch] = s;
    }
    audio->frame_count += 1;
    return 0;
}

float slime_audio_peak(const SlimeAudio *audio) {
    if (!audio || !audio->samples || audio->frame_count == 0) {
        return 0.0f;
    }
    size_t total = audio->frame_count * audio->channels;
    float peak = 0.0f;
    for (size_t i = 0; i < total; i++) {
        float v = audio->samples[i];
        if (v < 0.0f) {
            v = -v;
        }
        if (v > peak) {
            peak = v;
        }
    }
    return peak;
}

double slime_audio_rms(const SlimeAudio *audio) {
    if (!audio || !audio->samples || audio->frame_count == 0) {
        return 0.0;
    }
    size_t total = audio->frame_count * audio->channels;
    double sum_sq = 0.0;
    for (size_t i = 0; i < total; i++) {
        double v = (double)audio->samples[i];
        sum_sq += v * v;
    }
    return slime_sqrt_d(sum_sq / (double)total);
}

static int16_t sample_to_pcm16(float s) {
    if (!(s == s)) {
        return 0;
    }
    if (s >= 1.0f) {
        return 32767;
    }
    if (s <= -1.0f) {
        return -32767;
    }
    float scaled = s * 32767.0f;
    return scaled >= 0.0f ? (int16_t)(scaled + 0.5f) : (int16_t)(scaled - 0.5f);
}

uint64_t slime_audio_hash_fnv1a(const SlimeAudio *audio) {
    uint64_t h = fnv1a_init();
    if (!audio || !audio->samples) {
        return h;
    }
    h = fnv1a_update(h, &audio->sample_rate, sizeof(audio->sample_rate));
    h = fnv1a_update(h, &audio->channels, sizeof(audio->channels));
    size_t total = audio->frame_count * audio->channels;
    for (size_t i = 0; i < total; i++) {
        int16_t pcm = sample_to_pcm16(audio->samples[i]);
        uint8_t le[2];
        write_le16(le, (uint16_t)pcm);
        h = fnv1a_update(h, le, 2);
    }
    return h;
}

int slime_audio_write_wav(const SlimeAudio *audio, const char *path) {
    if (!audio || !audio->samples || !path || audio->channels == 0 || audio->sample_rate == 0) {
        return -1;
    }
    size_t total_samples = audio->frame_count * audio->channels;
    if (total_samples > (size_t)0xFFFFFFD0u / 2u) {
        return -1;
    }
    uint64_t byte_rate64 = (uint64_t)audio->sample_rate * (uint64_t)audio->channels * 2u;
    if (byte_rate64 > 0xFFFFFFFFu) {
        return -1;
    }
    uint32_t data_bytes = (uint32_t)(total_samples * 2u);
    uint32_t byte_rate = (uint32_t)byte_rate64;
    uint16_t block_align = (uint16_t)(audio->channels * 2u);

    uint8_t header[44];
    memcpy(header + 0, "RIFF", 4);
    write_le32(header + 4, 36u + data_bytes);
    memcpy(header + 8, "WAVE", 4);
    memcpy(header + 12, "fmt ", 4);
    write_le32(header + 16, 16u); /* PCM fmt chunk size */
    write_le16(header + 20, 1u);  /* PCM format = 1 */
    write_le16(header + 22, audio->channels);
    write_le32(header + 24, audio->sample_rate);
    write_le32(header + 28, byte_rate);
    write_le16(header + 32, block_align);
    write_le16(header + 34, 16u); /* bits per sample */
    memcpy(header + 36, "data", 4);
    write_le32(header + 40, data_bytes);

    FILE *fp = fopen(path, "wb");
    if (!fp) {
        return -1;
    }
    int ok = (fwrite(header, 1, sizeof(header), fp) == sizeof(header));
    for (size_t i = 0; ok && i < total_samples; i++) {
        uint8_t le[2];
        write_le16(le, (uint16_t)sample_to_pcm16(audio->samples[i]));
        if (fwrite(le, 1, 2, fp) != 2) {
            ok = 0;
        }
    }
    if (fclose(fp) != 0) {
        ok = 0;
    }
    return ok ? 0 : -1;
}

/* --- FrameBuffer --- */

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

/* Compact built-in 5x7 ASCII font covering printable range 0x20..0x7E. */
/* Each glyph uses 5 vertical columns, LSB = top row (bit 0..6). */
static void glyph_5x7(char c, uint8_t cols[5]) {
    static const uint8_t blank[5] = {0, 0, 0, 0, 0};
    memcpy(cols, blank, 5);
    if (c >= 'a' && c <= 'z') {
        c = (char)(c - 'a' + 'A');
    }
    switch (c) {
        case '0': { const uint8_t g[5] = {0x3E, 0x51, 0x49, 0x45, 0x3E}; memcpy(cols, g, 5); break; }
        case '1': { const uint8_t g[5] = {0x00, 0x42, 0x7F, 0x40, 0x00}; memcpy(cols, g, 5); break; }
        case '2': { const uint8_t g[5] = {0x42, 0x61, 0x51, 0x49, 0x46}; memcpy(cols, g, 5); break; }
        case '3': { const uint8_t g[5] = {0x21, 0x41, 0x45, 0x4B, 0x31}; memcpy(cols, g, 5); break; }
        case '4': { const uint8_t g[5] = {0x18, 0x14, 0x12, 0x7F, 0x10}; memcpy(cols, g, 5); break; }
        case '5': { const uint8_t g[5] = {0x27, 0x45, 0x45, 0x45, 0x39}; memcpy(cols, g, 5); break; }
        case '6': { const uint8_t g[5] = {0x3C, 0x4A, 0x49, 0x49, 0x30}; memcpy(cols, g, 5); break; }
        case '7': { const uint8_t g[5] = {0x01, 0x71, 0x09, 0x05, 0x03}; memcpy(cols, g, 5); break; }
        case '8': { const uint8_t g[5] = {0x36, 0x49, 0x49, 0x49, 0x36}; memcpy(cols, g, 5); break; }
        case '9': { const uint8_t g[5] = {0x06, 0x49, 0x49, 0x29, 0x1E}; memcpy(cols, g, 5); break; }
        case 'A': { const uint8_t g[5] = {0x7E, 0x11, 0x11, 0x11, 0x7E}; memcpy(cols, g, 5); break; }
        case 'B': { const uint8_t g[5] = {0x7F, 0x49, 0x49, 0x49, 0x36}; memcpy(cols, g, 5); break; }
        case 'C': { const uint8_t g[5] = {0x3E, 0x41, 0x41, 0x41, 0x22}; memcpy(cols, g, 5); break; }
        case 'D': { const uint8_t g[5] = {0x7F, 0x41, 0x41, 0x22, 0x1C}; memcpy(cols, g, 5); break; }
        case 'E': { const uint8_t g[5] = {0x7F, 0x49, 0x49, 0x49, 0x41}; memcpy(cols, g, 5); break; }
        case 'F': { const uint8_t g[5] = {0x7F, 0x09, 0x09, 0x09, 0x01}; memcpy(cols, g, 5); break; }
        case 'G': { const uint8_t g[5] = {0x3E, 0x41, 0x49, 0x49, 0x7A}; memcpy(cols, g, 5); break; }
        case 'H': { const uint8_t g[5] = {0x7F, 0x08, 0x08, 0x08, 0x7F}; memcpy(cols, g, 5); break; }
        case 'I': { const uint8_t g[5] = {0x00, 0x41, 0x7F, 0x41, 0x00}; memcpy(cols, g, 5); break; }
        case 'J': { const uint8_t g[5] = {0x20, 0x40, 0x41, 0x3F, 0x01}; memcpy(cols, g, 5); break; }
        case 'K': { const uint8_t g[5] = {0x7F, 0x08, 0x14, 0x22, 0x41}; memcpy(cols, g, 5); break; }
        case 'L': { const uint8_t g[5] = {0x7F, 0x40, 0x40, 0x40, 0x40}; memcpy(cols, g, 5); break; }
        case 'M': { const uint8_t g[5] = {0x7F, 0x02, 0x0C, 0x02, 0x7F}; memcpy(cols, g, 5); break; }
        case 'N': { const uint8_t g[5] = {0x7F, 0x04, 0x08, 0x10, 0x7F}; memcpy(cols, g, 5); break; }
        case 'O': { const uint8_t g[5] = {0x3E, 0x41, 0x41, 0x41, 0x3E}; memcpy(cols, g, 5); break; }
        case 'P': { const uint8_t g[5] = {0x7F, 0x09, 0x09, 0x09, 0x06}; memcpy(cols, g, 5); break; }
        case 'Q': { const uint8_t g[5] = {0x3E, 0x41, 0x51, 0x21, 0x5E}; memcpy(cols, g, 5); break; }
        case 'R': { const uint8_t g[5] = {0x7F, 0x09, 0x19, 0x29, 0x46}; memcpy(cols, g, 5); break; }
        case 'S': { const uint8_t g[5] = {0x46, 0x49, 0x49, 0x49, 0x31}; memcpy(cols, g, 5); break; }
        case 'T': { const uint8_t g[5] = {0x01, 0x01, 0x7F, 0x01, 0x01}; memcpy(cols, g, 5); break; }
        case 'U': { const uint8_t g[5] = {0x3F, 0x40, 0x40, 0x40, 0x3F}; memcpy(cols, g, 5); break; }
        case 'V': { const uint8_t g[5] = {0x1F, 0x20, 0x40, 0x20, 0x1F}; memcpy(cols, g, 5); break; }
        case 'W': { const uint8_t g[5] = {0x3F, 0x40, 0x38, 0x40, 0x3F}; memcpy(cols, g, 5); break; }
        case 'X': { const uint8_t g[5] = {0x63, 0x14, 0x08, 0x14, 0x63}; memcpy(cols, g, 5); break; }
        case 'Y': { const uint8_t g[5] = {0x07, 0x08, 0x70, 0x08, 0x07}; memcpy(cols, g, 5); break; }
        case 'Z': { const uint8_t g[5] = {0x61, 0x51, 0x49, 0x45, 0x43}; memcpy(cols, g, 5); break; }
        case ':': { const uint8_t g[5] = {0x00, 0x36, 0x36, 0x00, 0x00}; memcpy(cols, g, 5); break; }
        case '=': { const uint8_t g[5] = {0x14, 0x14, 0x14, 0x14, 0x14}; memcpy(cols, g, 5); break; }
        case '-': { const uint8_t g[5] = {0x08, 0x08, 0x08, 0x08, 0x08}; memcpy(cols, g, 5); break; }
        case '.': { const uint8_t g[5] = {0x00, 0x60, 0x60, 0x00, 0x00}; memcpy(cols, g, 5); break; }
        case '/': { const uint8_t g[5] = {0x20, 0x10, 0x08, 0x04, 0x02}; memcpy(cols, g, 5); break; }
        case '_': { const uint8_t g[5] = {0x40, 0x40, 0x40, 0x40, 0x40}; memcpy(cols, g, 5); break; }
        case ' ': break;
        default: { const uint8_t g[5] = {0x7F, 0x41, 0x41, 0x41, 0x7F}; memcpy(cols, g, 5); break; }
    }
}

static int is_fin_f(float x) {
    return (x - x) == 0.0f;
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
    if (!is_fin_f(x0) || !is_fin_f(y0) || !is_fin_f(x1) || !is_fin_f(y1) || !is_fin_f(x2) || !is_fin_f(y2)) {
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
    double min_x = dx0, max_x = dx0;
    double min_y = dy0, max_y = dy0;
    if (dx1 < min_x) min_x = dx1;
    if (dx2 < min_x) min_x = dx2;
    if (dx1 > max_x) max_x = dx1;
    if (dx2 > max_x) max_x = dx2;
    if (dy1 < min_y) min_y = dy1;
    if (dy2 < min_y) min_y = dy2;
    if (dy1 > max_y) max_y = dy1;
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
    if (min_x < 0.0) {
        min_x = 0.0;
    }
    if (min_y < 0.0) {
        min_y = 0.0;
    }
    if (max_x > fw) {
        max_x = fw;
    }
    if (max_y > fh) {
        max_y = fh;
    }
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

static uint32_t crc32_update(uint32_t crc, const uint8_t *data, size_t len) {
    for (size_t i = 0; i < len; i++) {
        crc ^= (uint32_t)data[i];
        for (int b = 0; b < 8; b++) {
            uint32_t mask = -(crc & 1u);
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc;
}

static void adler32_update(uint32_t *s1, uint32_t *s2, const uint8_t *data, size_t len) {
    uint32_t a = *s1;
    uint32_t b = *s2;
    for (size_t i = 0; i < len; i++) {
        a = (a + data[i]) % 65521u;
        b = (b + a) % 65521u;
    }
    *s1 = a;
    *s2 = b;
}

static int png_write_chunk(FILE *fp, const char type[4], const uint8_t *data, uint32_t len) {
    uint8_t len_be[4];
    uint8_t crc_be[4];
    write_be32(len_be, len);
    uint32_t crc = 0xFFFFFFFFu;
    crc = crc32_update(crc, (const uint8_t *)type, 4);
    if (len > 0 && data) {
        crc = crc32_update(crc, data, len);
    }
    write_be32(crc_be, ~crc);
    if (fwrite(len_be, 1, 4, fp) != 4) {
        return -1;
    }
    if (fwrite(type, 1, 4, fp) != 4) {
        return -1;
    }
    if (len > 0 && data && fwrite(data, 1, len, fp) != len) {
        return -1;
    }
    if (fwrite(crc_be, 1, 4, fp) != 4) {
        return -1;
    }
    return 0;
}

int slime_fb_write_png(const SlimeFrameBuffer *fb, const char *path) {
    if (!fb || !fb->pixels || !path || fb->width == 0 || fb->height == 0) {
        return -1;
    }
    /* Filtered scanline size: 1 filter byte + width * 4 RGBA bytes. */
    if (fb->width > 0x3FFFFFFFu) {
        return -1;
    }
    size_t row_bytes = (size_t)fb->width * 4u;
    size_t scan_bytes = 1u + row_bytes;
    if (scan_bytes > (size_t)-1 / (size_t)fb->height) {
        return -1;
    }
    size_t raw_len = scan_bytes * (size_t)fb->height;
    /* Cap raw_len well below 2 GiB so num_blocks and idat_len cannot wrap on 32-bit or 64-bit targets. */
    if (raw_len > 0x7F000000u) {
        return -1;
    }
    /* Stored DEFLATE stream: 2B zlib hdr + blocks (5B hdr + up to 65535B data) + 4B adler32. */
    size_t num_blocks = (raw_len + 65534u) / 65535u;
    if (num_blocks == 0) {
        num_blocks = 1;
    }
    size_t idat_len = 2u + num_blocks * 5u + raw_len + 4u;
    if (idat_len > 0x7FFFFFFFu) {
        return -1;
    }

    uint8_t *raw = (uint8_t *)slime_alloc(raw_len, 8);
    uint8_t *idat = (uint8_t *)slime_alloc(idat_len, 8);
    if (!raw || !idat) {
        slime_free(raw, raw_len);
        slime_free(idat, idat_len);
        return -1;
    }

    for (uint32_t y = 0; y < fb->height; y++) {
        uint8_t *dst = raw + (size_t)y * scan_bytes;
        dst[0] = 0; /* Filter type: None */
        memcpy(dst + 1, fb->pixels + (size_t)y * row_bytes, row_bytes);
    }

    size_t pos = 0;
    idat[pos++] = 0x78u; /* Zlib CMF: deflate, 32K window */
    idat[pos++] = 0x01u; /* Zlib FLG: FCHECK valid, no dict, fastest */
    uint32_t s1 = 1u;
    uint32_t s2 = 0u;
    size_t off = 0;
    while (off < raw_len) {
        size_t chunk = raw_len - off;
        if (chunk > 65535u) {
            chunk = 65535u;
        }
        uint8_t is_final = (off + chunk == raw_len) ? 1u : 0u;
        uint16_t len16 = (uint16_t)chunk;
        uint16_t nlen16 = (uint16_t)~len16;
        idat[pos++] = is_final;
        write_le16(idat + pos, len16);
        pos += 2;
        write_le16(idat + pos, nlen16);
        pos += 2;
        memcpy(idat + pos, raw + off, chunk);
        pos += chunk;
        adler32_update(&s1, &s2, raw + off, chunk);
        off += chunk;
    }
    uint32_t adler = (s2 << 16) | s1;
    write_be32(idat + pos, adler);
    pos += 4;

    FILE *fp = fopen(path, "wb");
    if (!fp) {
        slime_free(raw, raw_len);
        slime_free(idat, idat_len);
        return -1;
    }

    static const uint8_t png_sig[8] = { 137, 80, 78, 71, 13, 10, 26, 10 };
    uint8_t ihdr[13];
    write_be32(ihdr + 0, fb->width);
    write_be32(ihdr + 4, fb->height);
    ihdr[8] = 8;  /* bit depth */
    ihdr[9] = 6;  /* color type: RGBA */
    ihdr[10] = 0; /* compression */
    ihdr[11] = 0; /* filter */
    ihdr[12] = 0; /* interlace */

    int ok = 1;
    if (fwrite(png_sig, 1, 8, fp) != 8) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IHDR", ihdr, 13) != 0) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IDAT", idat, (uint32_t)pos) != 0) {
        ok = 0;
    }
    if (ok && png_write_chunk(fp, "IEND", 0, 0) != 0) {
        ok = 0;
    }
    if (fclose(fp) != 0) {
        ok = 0;
    }

    slime_free(raw, raw_len);
    slime_free(idat, idat_len);
    return ok ? 0 : -1;
}
