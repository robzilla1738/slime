/*
 * Self-test for `runtime/slime-rt-native/`.
 *
 * Exercises deterministic Clock, Input, multi-frame SoA particle rendering
 * to `.ppm` + `.png` with FNV-1a determinism check, and 48 kHz Audio synthesis
 * (zero `-lm`!) written to a standard 16-bit PCM `.wav` file.
 *
 * Optional CLI args: <out_dir> (defaults to writing files in /tmp and cleaning up).
 */

#include "slime_native_host.h"

#include <stdio.h>
#include <string.h>

#define PARTICLE_COUNT 6

static uint64_t render_particle_scene(const char *ppm_path, const char *png_path) {
    float pos[PARTICLE_COUNT * 2] = {
        -40.0f, -15.0f,
        -20.0f,  10.0f,
          0.0f,   0.0f,
         15.0f, -20.0f,
         30.0f,  15.0f,
         45.0f,  -5.0f,
    };
    float vel[PARTICLE_COUNT * 2] = {
        18.0f,  12.0f,
        10.0f,  -8.0f,
        -6.0f,  14.0f,
       -12.0f,  16.0f,
       -15.0f, -10.0f,
        -9.0f,   8.0f,
    };
    float life[PARTICLE_COUNT] = { 1.0f, 0.9f, 0.85f, 0.95f, 0.8f, 1.0f };
    float color[PARTICLE_COUNT * 4] = {
        0.3f, 1.0f, 0.55f, 1.0f,
        0.2f, 0.8f, 1.0f,  1.0f,
        1.0f, 0.85f, 0.2f, 1.0f,
        1.0f, 0.35f, 0.5f, 1.0f,
        0.7f, 0.4f, 1.0f,  1.0f,
        0.4f, 1.0f, 0.9f,  1.0f,
    };

    SlimeClock clock;
    SlimeInput input;
    SlimeFrameBuffer fb;
    slime_clock_init(&clock, 1.0 / 60.0, 8);
    slime_input_init(&input);
    slime_assert(slime_fb_init(&fb, 160, 120) == 0, "fb init", __FILE__, __LINE__);

    uint64_t hash_t0 = 0;
    for (int frame = 0; frame < 30; frame++) {
        if (frame == 5) {
            slime_input_set_key(&input, 32, 1); /* Space boost */
        }
        if (frame == 6) {
            slime_assert(slime_input_is_down(&input, 32) == 1, "key stays down", __FILE__, __LINE__);
            slime_assert(slime_input_was_pressed(&input, 32) == 0, "edge cleared", __FILE__, __LINE__);
        }
        uint32_t steps = slime_clock_step(&clock, 1.0 / 60.0 + 1e-9);
        float boost = slime_input_is_down(&input, 32) ? 1.5f : 1.0f;
        for (uint32_t s = 0; s < steps; s++) {
            float dt = (float)clock.fixed_dt;
            for (size_t i = 0; i < PARTICLE_COUNT; i++) {
                pos[i * 2u] += vel[i * 2u] * dt * boost;
                pos[i * 2u + 1u] += vel[i * 2u + 1u] * dt * boost;
                life[i] = life[i] > 0.01f ? life[i] - dt * 0.25f : 0.0f;
            }
        }
        slime_fb_clear(&fb, 14, 17, 22, 255);
        slime_fb_fill_rect(&fb, 4, 4, 152, 2, 48, 60, 80, 255);
        slime_fb_draw_soa_particles(&fb, pos, life, color, PARTICLE_COUNT, 10.0f);
        if (frame == 0) {
            hash_t0 = slime_fb_hash_fnv1a(&fb);
        }
        slime_input_end_frame(&input);
    }

    uint64_t final_hash = slime_fb_hash_fnv1a(&fb);
    slime_assert(final_hash != hash_t0, "framebuffer must evolve across frames", __FILE__, __LINE__);

    if (ppm_path) {
        slime_assert(slime_fb_write_ppm(&fb, ppm_path) == 0, "write ppm", __FILE__, __LINE__);
    }
    if (png_path) {
        slime_assert(slime_fb_write_png(&fb, png_path) == 0, "write png", __FILE__, __LINE__);
    }
    slime_fb_free(&fb);
    return final_hash;
}

static uint64_t render_synth_wav(const char *wav_path) {
    const uint32_t sr = 48000u;
    const size_t frames = 4800u; /* 100 ms deterministic clip */
    SlimeAudio audio;
    slime_assert(slime_audio_init(&audio, sr, 2u, frames) == 0, "audio init", __FILE__, __LINE__);

    /* Simple deterministic triangle + envelope DSP synth (zero -lm needed). */
    float phase = 0.0f;
    const float inc = 440.0f / (float)sr;
    for (size_t i = 0; i < frames; i++) {
        float tri = phase < 0.5f ? (phase * 4.0f - 1.0f) : (3.0f - phase * 4.0f);
        float env = (float)(frames - i) / (float)frames;
        float sample = tri * env * 0.6f;
        float stereo[2] = { sample, sample * 0.8f };
        slime_assert(slime_audio_push_frame(&audio, stereo) == 0, "push audio frame", __FILE__, __LINE__);
        phase += inc;
        if (phase >= 1.0f) {
            phase -= 1.0f;
        }
    }

    float peak = slime_audio_peak(&audio);
    double rms = slime_audio_rms(&audio);
    slime_assert(peak > 0.5f && peak <= 0.65f, "synth peak in expected range", __FILE__, __LINE__);
    slime_assert(rms > 0.1 && rms < 0.5, "synth rms in expected range", __FILE__, __LINE__);
    if (wav_path) {
        slime_assert(slime_audio_write_wav(&audio, wav_path) == 0, "write wav", __FILE__, __LINE__);
    }
    uint64_t hash = slime_audio_hash_fnv1a(&audio);
    slime_audio_free(&audio);
    return hash;
}

int main(int argc, char **argv) {
    char ppm_buf[256];
    char png_buf[256];
    char wav_buf[256];
    const char *ppm_path = NULL;
    const char *png_path = NULL;
    const char *wav_path = NULL;

    if (argc >= 2 && argv[1] && argv[1][0] != '\0') {
        snprintf(ppm_buf, sizeof(ppm_buf), "%s/scene.ppm", argv[1]);
        snprintf(png_buf, sizeof(png_buf), "%s/scene.png", argv[1]);
        snprintf(wav_buf, sizeof(wav_buf), "%s/synth.wav", argv[1]);
        ppm_path = ppm_buf;
        png_path = png_buf;
        wav_path = wav_buf;
    }

    slime_reset_alloc_stats();

    /* Verify deterministic bit-identical hashes across independent runs. */
    uint64_t h1 = render_particle_scene(ppm_path, png_path);
    uint64_t h2 = render_particle_scene(NULL, NULL);
    slime_assert(h1 == h2, "framebuffer render must be bit-deterministic", __FILE__, __LINE__);

    /* Regression: NaN clock delta must not poison accumulator, and extreme/non-finite circle coords must not trigger UB. */
    SlimeClock nan_clk;
    slime_clock_init(&nan_clk, 1.0 / 60.0, 8);
    double zero = 0.0;
    double nan_d = zero / zero;
    double inf_d = 1.0 / zero;
    slime_assert(slime_clock_step(&nan_clk, nan_d) == 0, "NaN delta yields 0 steps", __FILE__, __LINE__);
    slime_assert(slime_clock_step(&nan_clk, 1.0 / 60.0 + 1e-9) == 1, "clock recovers cleanly after NaN", __FILE__, __LINE__);

    SlimeFrameBuffer edge_fb;
    slime_assert(slime_fb_init(&edge_fb, 16, 16) == 0, "edge fb init", __FILE__, __LINE__);
    float nan_f = (float)nan_d;
    float inf_f = (float)inf_d;
    slime_fb_draw_circle(&edge_fb, 1e12f, 0.0f, 5.0f, 255, 0, 0, 255);
    slime_fb_draw_circle(&edge_fb, -1e12f, 1e12f, 5.0f, 255, 0, 0, 255);
    slime_fb_draw_circle(&edge_fb, nan_f, 0.0f, 5.0f, 255, 0, 0, 255);
    slime_fb_draw_circle(&edge_fb, inf_f, 0.0f, 5.0f, 255, 0, 0, 255);
    slime_fb_draw_circle(&edge_fb, 8.0f, 8.0f, inf_f, 255, 0, 0, 255);
    slime_fb_free(&edge_fb);

    uint64_t ah1 = render_synth_wav(wav_path);
    uint64_t ah2 = render_synth_wav(NULL);
    slime_assert(ah1 == ah2, "audio synth render must be bit-deterministic", __FILE__, __LINE__);

    /* Zero live heap bytes leaked across all allocations. */
    slime_assert(slime_live_bytes() == 0, "zero leaked bytes in native host", __FILE__, __LINE__);

    printf(
        "All runtime/slime-rt-native tests passed (fb_hash=0x%016llx, audio_hash=0x%016llx).\n",
        (unsigned long long)h1,
        (unsigned long long)ah1
    );
    return 0;
}
