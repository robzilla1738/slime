/*
 * Minimal headless native host runtime for compiled Slime programs and C-ABI libs.
 *
 * Provides deterministic:
 *   - Clock (fixed-timestep accumulator)
 *   - Input (64-key bitmask, edge transitions, pointer state)
 *   - Audio (PCM float buffer + standard 16-bit PCM RIFF/WAVE `.wav` writer)
 *   - FrameBuffer (RGBA8 software rasterizer for quads/circles/SoA particles,
 *     FNV-1a hash, binary P6 `.ppm` writer, and zero-dep valid `.png` writer)
 *
 * Zero external dependencies beyond `slime_rt.h` and standard C11 (no `-lm`).
 */

#ifndef SLIME_NATIVE_HOST_H
#define SLIME_NATIVE_HOST_H

#include "../slime-rt-c/slime_rt.h"

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* --- Deterministic Clock --- */
typedef struct SlimeClock {
    double fixed_dt;
    double max_delta;
    double accumulator;
    double sim_time;
    uint32_t max_substeps;
    uint64_t tick;
} SlimeClock;

void     slime_clock_init(SlimeClock *clock, double fixed_dt, uint32_t max_substeps);
uint32_t slime_clock_step(SlimeClock *clock, double delta_sec);

/* --- Deterministic Input (64 key slots + pointer) --- */
typedef struct SlimeInput {
    uint64_t keys_down;
    uint64_t keys_pressed;
    uint64_t keys_released;
    float    pointer_x;
    float    pointer_y;
    float    pointer_dx;
    float    pointer_dy;
    uint32_t pointer_buttons;
    uint8_t  pointer_down;
} SlimeInput;

void slime_input_init(SlimeInput *input);
void slime_input_set_key(SlimeInput *input, uint32_t key_id, int down);
void slime_input_set_pointer(SlimeInput *input, float x, float y, int down, uint32_t buttons);
int  slime_input_is_down(const SlimeInput *input, uint32_t key_id);
int  slime_input_was_pressed(const SlimeInput *input, uint32_t key_id);
int  slime_input_was_released(const SlimeInput *input, uint32_t key_id);
void slime_input_end_frame(SlimeInput *input);

/* --- Deterministic Audio + `.wav` Writer --- */
typedef struct SlimeAudio {
    float   *samples;      /* Interleaved float32 PCM in [-1, 1]. */
    uint32_t sample_rate;
    uint16_t channels;
    size_t   cap_frames;
    size_t   frame_count;
    int      owns_buffer;
} SlimeAudio;

int      slime_audio_init(SlimeAudio *audio, uint32_t sample_rate, uint16_t channels, size_t cap_frames);
void     slime_audio_init_borrowed(SlimeAudio *audio, float *buf, uint32_t sample_rate, uint16_t channels, size_t cap_frames);
void     slime_audio_free(SlimeAudio *audio);
void     slime_audio_clear(SlimeAudio *audio);
int      slime_audio_push_frame(SlimeAudio *audio, const float *frame_samples);
float    slime_audio_peak(const SlimeAudio *audio);
double   slime_audio_rms(const SlimeAudio *audio);
uint64_t slime_audio_hash_fnv1a(const SlimeAudio *audio);
int      slime_audio_write_wav(const SlimeAudio *audio, const char *path);

/* --- Deterministic RGBA8 FrameBuffer + `.ppm` / `.png` Writers --- */
typedef struct SlimeFrameBuffer {
    uint8_t *pixels;       /* Tightly packed RGBA8 (width * height * 4 bytes). */
    uint32_t width;
    uint32_t height;
    int      owns_buffer;
} SlimeFrameBuffer;

int      slime_fb_init(SlimeFrameBuffer *fb, uint32_t width, uint32_t height);
void     slime_fb_free(SlimeFrameBuffer *fb);
void     slime_fb_clear(SlimeFrameBuffer *fb, uint8_t r, uint8_t g, uint8_t b, uint8_t a);
void     slime_fb_blend_pixel(SlimeFrameBuffer *fb, int32_t x, int32_t y, uint8_t r, uint8_t g, uint8_t b, uint8_t a);
void     slime_fb_fill_rect(SlimeFrameBuffer *fb, int32_t x, int32_t y, int32_t w, int32_t h, uint8_t r, uint8_t g, uint8_t b, uint8_t a);
/* Shared software rasterizer for live and headless hosts. */
void slime_fb_fill_triangle(
    SlimeFrameBuffer *fb,
    float x0, float y0,
    float x1, float y1,
    float x2, float y2,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
);
void slime_fb_draw_text(
    SlimeFrameBuffer *fb,
    int32_t x, int32_t y,
    const char *text,
    uint32_t scale,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
);

void     slime_fb_draw_circle(SlimeFrameBuffer *fb, float cx, float cy, float radius, uint8_t r, uint8_t g, uint8_t b, uint8_t a);
void     slime_fb_draw_soa_particles(
    SlimeFrameBuffer *fb,
    const float *pos_xy,
    const float *life,
    const float *color_rgba,
    size_t count,
    float radius
);
uint64_t slime_fb_hash_fnv1a(const SlimeFrameBuffer *fb);
int      slime_fb_write_ppm(const SlimeFrameBuffer *fb, const char *path);
int      slime_fb_write_png(const SlimeFrameBuffer *fb, const char *path);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_NATIVE_HOST_H */
