/*
 * Cross-OS C11 app shell runtime (T21 Phase A):
 * Platform selector macros (macOS/Linux/Windows/Virtual), Window, Input queue,
 * Clipboard, scripted FileDialog, lock-free SPSC stereo f32 AudioRing, and
 * canonical event recorder hook.
 */
#pragma once
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>

#if defined(__APPLE__)
#define SLIME_APP_PLATFORM_MACOS 1
#elif defined(_WIN32)
#define SLIME_APP_PLATFORM_WINDOWS 1
#elif defined(__linux__)
#define SLIME_APP_PLATFORM_LINUX 1
#else
#define SLIME_APP_PLATFORM_VIRTUAL 1
#endif

typedef enum {
    SLIME_APP_EV_FRAME = 0,
    SLIME_APP_EV_RESIZE = 1,
    SLIME_APP_EV_INPUT_KEY = 2,
    SLIME_APP_EV_CLIPBOARD = 3,
    SLIME_APP_EV_DIALOG = 4,
    SLIME_APP_EV_AUDIO_TICK = 5
} slime_app_ev_kind_t;

typedef struct {
    uint32_t kind;
    uint64_t a;
    uint64_t b;
} slime_app_event_t;

typedef struct {
    _Alignas(64) _Atomic size_t head;
    _Alignas(64) _Atomic size_t tail;
    float *samples;
    size_t capacity; /* power of 2 */
    size_t mask;
    uint16_t channels;
} slime_audio_ring_t;

typedef struct {
    uint32_t width;
    uint32_t height;
    float dpi_scale;
    int is_open;
    int fullscreen;
    uint64_t frame;
    char title[128];
    char clipboard[512];
    char next_open_path[256];
    int has_open_path;
    slime_audio_ring_t audio;
    slime_app_event_t *events;
    size_t event_count;
    size_t event_cap;
} slime_app_shell_t;

int slime_audio_ring_init(slime_audio_ring_t *ring, size_t frame_cap, uint16_t channels);
void slime_audio_ring_destroy(slime_audio_ring_t *ring);
size_t slime_audio_ring_push(slime_audio_ring_t *ring, const float *src, size_t sample_count);
size_t slime_audio_ring_pop(slime_audio_ring_t *ring, float *dst, size_t sample_count);

int slime_app_shell_init(slime_app_shell_t *s, const char *title, uint32_t w, uint32_t h, float dpi, size_t audio_frames, size_t event_cap);
void slime_app_shell_destroy(slime_app_shell_t *s);
void slime_app_shell_tick(slime_app_shell_t *s, uint64_t dt_ns);
void slime_app_shell_resize(slime_app_shell_t *s, uint32_t w, uint32_t h, float dpi);
void slime_app_shell_set_clipboard(slime_app_shell_t *s, const char *text);
const char *slime_app_shell_get_clipboard(const slime_app_shell_t *s);
void slime_app_shell_queue_open_path(slime_app_shell_t *s, const char *path);
int slime_app_shell_open_dialog(slime_app_shell_t *s, char *out_buf, size_t out_cap);
const char *slime_app_platform_name(void);
