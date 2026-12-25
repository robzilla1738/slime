/*
 * Strict C11 cross-OS virtual/native app shell runtime & lock-free SPSC audio ring (T21).
 */
#include "slime_app_shell.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

static size_t next_pow2(size_t n) {
    size_t p = 1u;
    while (p < n) {
        if (p > (SIZE_MAX >> 1)) return 0;
        p <<= 1;
    }
    return p;
}

static void record_event(slime_app_shell_t *s, uint32_t kind, uint64_t a, uint64_t b) {
    if (!s || !s->events || s->event_count >= s->event_cap) return;
    s->events[s->event_count].kind = kind;
    s->events[s->event_count].a = a;
    s->events[s->event_count].b = b;
    s->event_count++;
}

static void copy_cstr(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0) return;
    if (!src) { dst[0] = '\0'; return; }
    size_t n = strlen(src);
    if (n >= cap) n = cap - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

const char *slime_app_platform_name(void) {
#if defined(SLIME_APP_PLATFORM_MACOS)
    return "macos-cocoa-metal";
#elif defined(SLIME_APP_PLATFORM_WINDOWS)
    return "windows-win32-d3d12";
#elif defined(SLIME_APP_PLATFORM_LINUX)
    return "linux-wayland-vulkan";
#else
    return "virtual-headless";
#endif
}

int slime_audio_ring_init(slime_audio_ring_t *ring, size_t frame_cap, uint16_t channels) {
    if (!ring || channels == 0 || channels > 8u) return 0;
    memset(ring, 0, sizeof(*ring));
    size_t min_frames = frame_cap < 16u ? 16u : frame_cap;
    if (min_frames > SIZE_MAX / (size_t)channels) return 0;
    size_t cap = next_pow2(min_frames * (size_t)channels);
    if (cap == 0 || cap > SIZE_MAX / sizeof(float)) return 0;
    ring->samples = (float *)calloc(cap, sizeof(float));
    if (!ring->samples) return 0;
    ring->capacity = cap;
    ring->mask = cap - 1u;
    ring->channels = channels;
    atomic_init(&ring->head, 0);
    atomic_init(&ring->tail, 0);
    return 1;
}

void slime_audio_ring_destroy(slime_audio_ring_t *ring) {
    if (!ring) return;
    free(ring->samples);
    ring->samples = NULL;
    ring->capacity = 0;
    ring->mask = 0;
}

size_t slime_audio_ring_push(slime_audio_ring_t *ring, const float *src, size_t sample_count) {
    if (!ring || !ring->samples || !src || sample_count == 0) return 0;
    size_t head = atomic_load_explicit(&ring->head, memory_order_relaxed);
    size_t tail = atomic_load_explicit(&ring->tail, memory_order_acquire);
    size_t free_slots = ring->capacity - (head - tail);
    size_t n = sample_count < free_slots ? sample_count : free_slots;
    for (size_t i = 0; i < n; i++) {
        ring->samples[(head + i) & ring->mask] = src[i];
    }
    atomic_store_explicit(&ring->head, head + n, memory_order_release);
    return n;
}

size_t slime_audio_ring_pop(slime_audio_ring_t *ring, float *dst, size_t sample_count) {
    if (!ring || !ring->samples || !dst || sample_count == 0) return 0;
    size_t tail = atomic_load_explicit(&ring->tail, memory_order_relaxed);
    size_t head = atomic_load_explicit(&ring->head, memory_order_acquire);
    size_t avail = head - tail;
    size_t n = sample_count < avail ? sample_count : avail;
    for (size_t i = 0; i < n; i++) {
        dst[i] = ring->samples[(tail + i) & ring->mask];
    }
    atomic_store_explicit(&ring->tail, tail + n, memory_order_release);
    return n;
}

int slime_app_shell_init(
    slime_app_shell_t *s,
    const char *title,
    uint32_t w,
    uint32_t h,
    float dpi,
    size_t audio_frames,
    size_t event_cap
) {
    if (!s) return 0;
    memset(s, 0, sizeof(*s));
    if (!slime_audio_ring_init(&s->audio, audio_frames, 2u)) return 0;
    if (event_cap > 0) {
        if (event_cap > SIZE_MAX / sizeof(slime_app_event_t)) {
            slime_audio_ring_destroy(&s->audio);
            return 0;
        }
        s->events = (slime_app_event_t *)calloc(event_cap, sizeof(slime_app_event_t));
        if (!s->events) {
            slime_audio_ring_destroy(&s->audio);
            return 0;
        }
        s->event_cap = event_cap;
    }
    s->width = w > 0 ? w : 1u;
    s->height = h > 0 ? h : 1u;
    s->dpi_scale = (isfinite(dpi) && dpi > 0.0f) ? dpi : 1.0f;
    s->is_open = 1;
    copy_cstr(s->title, sizeof(s->title), title ? title : "Slime App");
    return 1;
}

void slime_app_shell_destroy(slime_app_shell_t *s) {
    if (!s) return;
    slime_audio_ring_destroy(&s->audio);
    free(s->events);
    s->events = NULL;
    s->event_count = 0;
    s->event_cap = 0;
}

void slime_app_shell_tick(slime_app_shell_t *s, uint64_t dt_ns) {
    if (!s) return;
    s->frame++;
    record_event(s, SLIME_APP_EV_FRAME, s->frame, dt_ns);
}

void slime_app_shell_resize(slime_app_shell_t *s, uint32_t w, uint32_t h, float dpi) {
    if (!s) return;
    s->width = w > 0 ? w : 1u;
    s->height = h > 0 ? h : 1u;
    if (isfinite(dpi) && dpi > 0.0f) s->dpi_scale = dpi;
    record_event(s, SLIME_APP_EV_RESIZE, ((uint64_t)s->width << 32) | s->height, 0);
}

void slime_app_shell_set_clipboard(slime_app_shell_t *s, const char *text) {
    if (!s) return;
    copy_cstr(s->clipboard, sizeof(s->clipboard), text);
    record_event(s, SLIME_APP_EV_CLIPBOARD, (uint64_t)strlen(s->clipboard), 1);
}

const char *slime_app_shell_get_clipboard(const slime_app_shell_t *s) {
    return s ? s->clipboard : "";
}

void slime_app_shell_queue_open_path(slime_app_shell_t *s, const char *path) {
    if (!s) return;
    copy_cstr(s->next_open_path, sizeof(s->next_open_path), path);
    s->has_open_path = (s->next_open_path[0] != '\0');
}

int slime_app_shell_open_dialog(slime_app_shell_t *s, char *out_buf, size_t out_cap) {
    if (!s || !out_buf || out_cap == 0) return 0;
    if (!s->has_open_path) {
        out_buf[0] = '\0';
        record_event(s, SLIME_APP_EV_DIALOG, 0, 0);
        return 0;
    }
    copy_cstr(out_buf, out_cap, s->next_open_path);
    s->has_open_path = 0;
    record_event(s, SLIME_APP_EV_DIALOG, (uint64_t)strlen(out_buf), 1);
    return 1;
}
