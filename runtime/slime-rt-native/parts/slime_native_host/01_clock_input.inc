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

