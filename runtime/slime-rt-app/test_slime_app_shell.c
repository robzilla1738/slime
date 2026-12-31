/* Virtual app shell + SPSC audio ring TSan/ASan/UBSan test (T21 Phase A). */
#include "slime_app_shell.h"

#include <assert.h>
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>

#define TOTAL_SAMPLES 4096u

typedef struct {
    slime_audio_ring_t *ring;
    int checksum_ok;
} audio_ctx_t;

static void *producer_fn(void *arg) {
    audio_ctx_t *ctx = (audio_ctx_t *)arg;
    size_t sent = 0;
    while (sent < TOTAL_SAMPLES) {
        float batch[64];
        size_t n = TOTAL_SAMPLES - sent;
        if (n > 64u) n = 64u;
        for (size_t i = 0; i < n; i++) batch[i] = (float)(sent + i) * 0.001f;
        size_t got = 0;
        while (got < n) got += slime_audio_ring_push(ctx->ring, batch + got, n - got);
        sent += n;
    }
    return NULL;
}

static void *consumer_fn(void *arg) {
    audio_ctx_t *ctx = (audio_ctx_t *)arg;
    size_t recvd = 0;
    int ok = 1;
    while (recvd < TOTAL_SAMPLES) {
        float batch[48];
        size_t want = TOTAL_SAMPLES - recvd;
        if (want > 48u) want = 48u;
        size_t n = slime_audio_ring_pop(ctx->ring, batch, want);
        for (size_t i = 0; i < n; i++) {
            float expect = (float)(recvd + i) * 0.001f;
            if (fabsf(batch[i] - expect) > 1e-6f) ok = 0;
        }
        recvd += n;
    }
    ctx->checksum_ok = ok;
    return NULL;
}

int main(void) {
    slime_app_shell_t shell;
    assert(slime_app_shell_init(&shell, "Studio", 1280, 720, 2.0f, 128, 32));
    assert(slime_app_platform_name()[0] != '\0');
    slime_app_shell_tick(&shell, 16666667ULL);
    slime_app_shell_resize(&shell, 1920, 1080, 2.0f);
    slime_app_shell_resize(&shell, 1920, 1080, INFINITY);
    assert(shell.dpi_scale == 2.0f);
    slime_app_shell_set_clipboard(&shell, "hello slime");
    assert(strcmp(slime_app_shell_get_clipboard(&shell), "hello slime") == 0);
    slime_app_shell_queue_open_path(&shell, "/tmp/scene.slime");
    char path[64];
    assert(slime_app_shell_open_dialog(&shell, path, sizeof(path)));
    assert(strcmp(path, "/tmp/scene.slime") == 0);
    assert(!slime_app_shell_open_dialog(&shell, path, sizeof(path)));
    assert(shell.event_count == 6u);

    audio_ctx_t ctx = { &shell.audio, 0 };
    pthread_t prod, cons;
    assert(pthread_create(&prod, NULL, producer_fn, &ctx) == 0);
    assert(pthread_create(&cons, NULL, consumer_fn, &ctx) == 0);
    assert(pthread_join(prod, NULL) == 0);
    assert(pthread_join(cons, NULL) == 0);
    assert(ctx.checksum_ok);

    /* Null/overflow guards */
    assert(!slime_app_shell_init(NULL, "x", 1, 1, 1.0f, 16, 4));
    assert(!slime_audio_ring_init(NULL, 16, 2));
    assert(slime_audio_ring_push(NULL, NULL, 0) == 0);
    assert(slime_audio_ring_pop(NULL, NULL, 0) == 0);
    slime_audio_ring_destroy(NULL);
    slime_audio_ring_t standalone;
    assert(slime_audio_ring_init(&standalone, 8, 2));
    float sample[2] = { 0.25f, -0.5f };
    assert(slime_audio_ring_push(&standalone, sample, 2) == 2u);
    slime_audio_ring_destroy(&standalone);
    assert(standalone.samples == NULL && standalone.capacity == 0u && standalone.mask == 0u);
    assert(slime_audio_ring_push(&standalone, sample, 2) == 0u);
    assert(slime_audio_ring_pop(&standalone, sample, 2) == 0u);
    slime_audio_ring_destroy(&standalone);
    slime_app_shell_destroy(&shell);
    printf("ALL runtime/slime-rt-app tests passed (%s).\n", slime_app_platform_name());
    return 0;
}
